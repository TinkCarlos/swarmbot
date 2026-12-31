"""Opt-in, isolated end-to-end check; consumes existing ChatGPT plan quota. Never run automatically."""
import argparse
import json
import os
from pathlib import Path
import shutil
import signal
import sqlite3
import subprocess
import tempfile
import time
import uuid


def uid():
    return str(uuid.uuid4())


parser = argparse.ArgumentParser()
parser.add_argument('--binary', type=Path, required=True)
parser.add_argument('--engine',type=Path)
parser.add_argument('--codex-bin', type=Path, required=True)
parser.add_argument('--case', choices=['peer','write','compare','stop','chat','crash','gate','fallback','replace','multi','planned','no-engine','conflict','budget','apply','forbid','revoke','disconnect','peer-stop','cross','branch','stage-stop','stage-revoke','stage-crash','unchanged','batch-deny','permissions','scope','health','backoff','peer-bound','peer-cycle','patch-revoke','stage-early','stage-late','peer-revoke','peer-capacity','fallback-budget'], required=True)
args = parser.parse_args()
if args.case.startswith('stage-') and not args.engine:
    parser.error(f'--engine is required for case {args.case}')
root = Path(tempfile.mkdtemp(prefix='swarm-live-', dir='/private/tmp'))
print(root, args.case, flush=True)
data = root / 'db'
repo = root / 'repo'
repo.mkdir()
for file in ['Cargo.toml', 'Cargo.lock']:
    shutil.copyfile(Path(__file__).resolve().parents[1] / file, repo / file)
shutil.copytree(Path(__file__).resolve().parents[1] / 'src', repo / 'src')
cli = str(args.binary.resolve(strict=True))
env = dict(HOME=str(root), PATH='/usr/bin:/bin', TMPDIR=str(root))


def start():
    proc = subprocess.Popen([cli,'daemon','--data-dir',str(data),'--codex-bin',str(args.codex_bin),'--peer-depth','2' if args.case=='peer-bound' else '3'], env=env, cwd=root, stdout=subprocess.PIPE, text=True)
    assert 'DAEMON_READY' in proc.stdout.readline(), 'startup failed'
    return proc


def call(op, **kw):
    payload = subprocess.check_output([cli,'client','--data-dir',str(data),'--op',op,'--body',json.dumps(kw)], env=env,cwd=root,text=True,timeout=10)
    r = json.loads(payload)
    assert r['ok'], r
    return r


def snap():
    return call('ReadSnapshot',groupId=group['id'],turnId=turn)['selectedTurn']


def wait(test, limit=700):
    end=time.monotonic()+limit
    while time.monotonic()<end:
        state=snap()
        if test(state): return state
        assert state['turn']['status'] not in ('failed','partial','completed','waiting_user','stopped'),state['turn']
        time.sleep(0.15)
    raise AssertionError(snap()['turn'])


def reject(code, op, **kw):
    try:
        call(op, **kw)
    except AssertionError as err:
        assert err.args[0]['code']==code,err
        return
    raise AssertionError(f'{op} must refuse with {code}')


def query(db, sql):
    with sqlite3.connect(f'file:{data}/{db}.db?mode=ro',uri=True) as conn:
        return conn.execute(sql).fetchall()


def stop_during_stage():
    # Only signal the engine child started in this isolated test.
    wait(lambda s:any(r['processStage']=='accepted' for r in s['runs']),20)
    end=time.monotonic()+150
    while not query('cow','SELECT run_id FROM bot_runs'):
        assert time.monotonic()<end and not query('swarm',"SELECT 1 FROM swarm_group_turns WHERE status IN ('waiting_user','failed','partial','completed')"),snap()['turn']
        time.sleep(.005)
    engine.send_signal(signal.SIGSTOP)
    try:
        rows=query('swarm',"SELECT run_id FROM swarm_artifact_intents WHERE json_extract(intent_json,'$.staging')=1")
        assert len(rows)==1,rows
        assert query('cow','SELECT root_run_id,slot_id FROM bot_runs')==[(rows[0][0],'slot-'+rows[0][0])]
        if args.case=='stage-revoke':
            call('Admin',action='save_details',id='dev',details=dict(permissionMode='chat'))
        else:
            call('StopTurn',groupId=group['id'],turnId=turn)
            assert snap()['turn']['status']=='stopping'
            if args.case=='stage-crash':
                proc.kill()
                proc.wait()
    finally:
        engine.send_signal(signal.SIGCONT)


def shutdown():
    call('Shutdown')
    assert proc.wait(timeout=12)==0


engine=None
if args.engine:
    data.mkdir(mode=0o700)
    engine=subprocess.Popen([str(args.engine.resolve(strict=True)),'serve','--socket',str(data/'cow.sock'),'--db',str(data/'cow.db'),'--sandbox-root',str(data/'sandboxes')],cwd=data,env=env,stdout=subprocess.PIPE,text=True)
    assert json.loads(engine.stdout.readline())['ready']
proc=start()
try:
    if args.case=='health':
        agents=['codex','claude','pi','cursor','opencode','antigravity','acp']
        for a in agents:
            call('Admin',action='save_bot',create=True,bot=dict(id=a,name=a,enabled=True,agent=a))
        health=call('Admin',action='health',ids=agents)['health']
        assert {h['agent'] for h in health}==set(agents)
        for h in health:
            print(h)
            if h['agent']!='codex':
                assert '不可运行' in h['capability']
        print('PASS health')
        raise SystemExit
    roles={'lead':'群主，按要求派发任务并汇总。','dev':'开发者。需要咨询时先委托 review。','review':'代码复核。收到咨询后先委托 audit 做事实核查。','audit':'事实核查员，给出依据。'}
    for bot in roles:
        call('Admin',action='save_bot',create=True,bot=dict(id=bot,name=bot,enabled=True,agent='codex'))
    for bot,role in roles.items():
        alt='gpt-4.1' if args.case=='branch' else 'gpt-6.2-astra'
        recover=args.case in ('fallback','replace','fallback-budget') and bot=='dev'
        peers={'dev':['review'],'review':['dev'] if args.case=='peer-cycle' else ['audit']}.get(bot,[])
        call('Admin',action='save_details',id=bot,details=dict(permissionMode='agent',seatbeltProfile='workspace_write',routingPrompt=role,allowedPeerIds=peers,model='gpt-4.1' if recover else 'gpt-6.2-sol',fallbackBotIds=['audit'] if recover and args.case!='replace' else [],maxTotalTokens=1 if args.case=='fallback-budget' and bot=='audit' else None,extraModels=[dict(agent='codex',model=alt)]))
    print(call('Admin',action='health',ids=['lead']))
    group=call('ManageGroup',action='create',createId=uid(),form=dict(name='SwarmBot 隔离验收',coordinatorBotId='lead',memberBotIds=list(roles)[1:],workspaceDir=str(repo)))['group']
    body=dict(groupId=group['id'],clientMessageId=uid(),text='用一句话说明 APFS 写时复制的用途。',mentions=['dev'])
    op='SubmitTurn'
    if args.case=='peer-capacity':
        call('Settings',action='save',settings=dict(enabled=True,globalLimit=1,engineLimit=1,botLimit=1,retention=500))
    if args.case in ('peer','peer-stop','peer-capacity','peer-revoke'):
        body.update(mentions=[],text='请群主只派 dev，完成以下逐级咨询，不要并行派给其他人：dev 必须先用 peer 咨询 review，要求 review 先用 peer 咨询 audit：Rust 的 str.len() 是字节数还是字符数？请 audit 用“群”举例，review 核对，dev 收到后给建议。群主最终汇总。')
    if args.case in ('peer-bound','peer-cycle'):
        body.update(mentions=[],text='群主只派给 dev 一项任务，不要直接回答。dev 必须先通过 peer 咨询 review：Rust 的 str.len() 是字节数还是字符数？review 如果可用名单为空请直接回答，不可额外委托。群主最后汇总。')
    if args.case=='branch':
        body['comparison']=dict(mode='codex',botId='dev',models=['gpt-6.2-sol',alt])
    if args.case in ('fallback','replace','fallback-budget'):
        body.update(mentions=['dev','review'])
    if args.case in ('write','compare','gate','multi','planned','no-engine','conflict','budget','apply','forbid','revoke','stage-stop','stage-revoke','stage-crash','unchanged','batch-deny','permissions','scope','patch-revoke','stage-early','stage-late'):
        paths=['Cargo.toml','review.md']
        body.update(mentions=['dev','review'] if args.case=='write' else ['dev'], text='dev 仅修改 Cargo.toml，紧跟 [package] 新增一行注释 # SwarmBot macOS，保留其他字节。review 仅读取 Cargo.toml 并只写 review.md，说明当前 crate 名、版本和 UI 开关。必须输出真实编辑。')
        if args.case in ('multi','planned'):
            body.update(mentions=['dev','review'] if args.case=='multi' else [],text='只安排 dev 执行对比任务，必须正确标注 comparisonPlanItemId。' + body['text'].split('review')[0] + 'review 若被点名仅写 review.md，说明 crate 版本。')
        if args.case in ('compare','multi','planned','apply','patch-revoke'):
            body['comparison']=dict(mode='codex',botId='dev',models=['gpt-6.2-sol','gpt-6.2-astra'])
        op='SubmitWorkspaceTurn'
        gates=[{'FileExists':'review.md'}] if args.case=='gate' else []
        if args.case=='planned':
            body['text']='只安排 dev 一项任务，请标注 comparisonPlanItemId。dev 在 Cargo.toml 的 [package] 下加一行注释 # SwarmBot macOS，其他字节不变。必须返回编辑。'
        body=dict(configRevision=group['configRevision'],scope=dict(paths=paths,policy=dict(write_scope_globs=paths,forbidden_patterns=[],objective_gates=gates)),request=body)
        if args.case=='unchanged':
            body['request']['text']='仅报告 Cargo.toml 的包名和版本，不改文件，edits 为空数组。'
        if args.case=='batch-deny':
            body['request']['text']='返回两个 edits，第一项修改 Cargo.toml，在 [package] 下加注释 # SwarmBot macOS；第二项写 review.md，写入该 crate 的版本。'
        if args.case=='scope':
            body['scope']['policy']['write_scope_globs']=['review.md']
        if args.case=='permissions':
            for mode in ('chat','plan','ask'):
                call('Admin',action='save_details',id='dev',details=dict(permissionMode=mode,seatbeltProfile='workspace_write'))
                reject('POLICY_REVOKED',op,**body)
            call('Admin',action='save_details',id='dev',details=dict(permissionMode='full',seatbeltProfile='workspace_write'))
        if args.case in ('forbid','batch-deny'):
            body['scope']['policy']['forbidden_patterns']=[{'PathGlob':'Cargo.toml'}]
        if args.case=='budget':
            body['scope']['policy']['max_total_tokens']=1
    original=(repo/'Cargo.toml').read_text()
    turn=call(op,**body)['turnId']
    assert call(op,**body)['deduplicated']
    print('turn',turn,flush=True)
    if args.case in ('stage-early','stage-late'):
        current=wait(lambda s:any((data/'.swarmbot-workspaces'/r['runId']/'base-0').exists() for r in s['runs']),20)
        rid=current['runs'][0]['runId']
        early=args.case=='stage-early'
        # Delay the actual second ping, or the engine's first write transaction. No rows fabricated.
        if early:
            engine.send_signal(signal.SIGSTOP)
        else:
            lock=sqlite3.connect(data/'cow.db')
            lock.execute('BEGIN IMMEDIATE')
        try:
            intent="SELECT run_id FROM swarm_artifact_intents WHERE json_extract(intent_json,'$.staging')=1 AND json_extract(intent_json,'$.not_sent')="+str(int(early))
            wait(lambda s:query('swarm',intent)==[(rid,)],150)
            assert not query('cow','SELECT run_id FROM bot_runs')
            stop=call('StopTurn',groupId=group['id'],turnId=turn)
            assert stop['status']=='stopping' and query('swarm',intent)==[(rid,)]
            proc.kill();proc.wait()
        finally:
            if early:
                engine.send_signal(signal.SIGCONT)
            else:
                lock.rollback();lock.close()
        if not early:
            end=time.monotonic()+12
            while not query('cow','SELECT run_id FROM bot_runs WHERE finished_at_ms IS NOT NULL'):
                assert time.monotonic()<end,query('cow','SELECT run_id,status,pid FROM bot_runs')
                time.sleep(.05)
            assert (data/'runs'/rid/'seed'/'part-0').read_text()==original
            assert not list(data.glob('grant-*'))
        proc=start()
        assert snap()['turn']['stopId']==stop['stopId']
    elif args.case.startswith('stage-'):
        stop_during_stage()
        if args.case=='stage-crash':
            end=time.monotonic()+10
            while not query('cow','SELECT pid FROM bot_runs WHERE finished_at_ms IS NOT NULL'):
                assert time.monotonic()<end
                time.sleep(.05)
            engine.terminate()
            assert engine.wait(timeout=10)==0
            proc=start()
            unknown=snap()['turn']
            assert unknown['status']=='stopping' and unknown['errorCode']=='OUTCOME_UNKNOWN',unknown
            assert query('swarm','SELECT run_id FROM swarm_artifact_intents')
            reject('WORKSPACE_UNKNOWN',op,**dict(body,request=dict(body['request'],clientMessageId=uid())))
            proc.kill()
            proc.wait()
            engine=subprocess.Popen(engine.args,cwd=data,env=env,stdout=subprocess.PIPE,text=True)
            assert json.loads(engine.stdout.readline())['ready']
            proc=start()
    if args.case=='conflict':
        wait(lambda s:any((data/'.swarmbot-workspaces'/r['runId']/'base-0').exists() for r in s['runs']),15)
        (repo/'Cargo.toml').write_text(original.replace('[package]','[package]\n# local revision'))
    if args.case=='revoke':
        wait(lambda s:any((data/'.swarmbot-workspaces'/r['runId']/'base-0').exists() for r in s['runs']),15)
        call('Admin',action='save_details',id='dev',details=dict(permissionMode='chat'))
    if args.case in ('peer-revoke','peer-capacity'):
        wait(lambda s:any(r['botId']=='review' and r['processStage']=='accepted' for r in s['runs']))
        if args.case=='peer-revoke':
            call('Admin',action='save_details',id='dev',details=dict(permissionMode='chat',allowedPeerIds=[]))
        else:
            reject('BUSY','SubmitTurn',**dict(body,clientMessageId=uid(),mentions=['audit']))
            assert query('swarm','SELECT id FROM swarm_group_turns')==[(turn,)]
    if args.case=='peer-stop':
        wait(lambda s:any(r['botId']=='audit' and r['processStage']=='accepted' for r in s['runs']))
        call('StopTurn',groupId=group['id'],turnId=turn)
    if args.case=='cross':
        other=dict(body,clientMessageId=uid(),comparison=dict(mode='codex',botId='dev',models=['gpt-6.2-sol','gpt-6.2-astra']))
        try:
            call('SubmitTurn',**other)
        except AssertionError as e:
            assert e.args[0]['code']=='COMPARISON_TASK_CONFLICT',e
        else:
            raise AssertionError('accepted conflicting models')
    if args.case=='disconnect':
        running=wait(lambda s:any(r['processStage']=='accepted' for r in s['runs']),15)
        run=data/'runs'/running['runs'][0]['runId']
        pid,ppid,*_=map(int,(run/'leaf.id').read_text().split()[:3])
        assert int((run/'job.id').read_text().split()[0])==ppid
        assert int(subprocess.check_output(['/bin/ps','-p',str(pid),'-o','ppid=']))==ppid
        assert subprocess.check_output(['/bin/ps','-p',str(pid),'-o','comm='],text=True).strip()==str(args.codex_bin)
        os.kill(pid,9)
    if args.case in ('stop','crash'):
        wait(lambda s:any(r['processStage']=='accepted' for r in s['runs']),10)
        if args.case=='stop':
            print(call('StopTurn',groupId=group['id'],turnId=turn))
        else:
            proc.kill();proc.wait();proc=start()
    state=wait(lambda s:s['turn']['status'] not in ('pending','running','planning','stopping','verifying','recovering'))
    if args.case=='backoff':
        before,=state['runs']
        proof=before['terminalReceipt']
        assert proof['reasonCode']=='AGENT_TRANSPORT_FAILED','No transient incident; backoff not exercised'
        deadline=proof['finishedAtMs']+5000  # restart must land inside the 5s backoff window to prove persistence
        call('ReplaceRun',groupId=group['id'],turnId=turn,runId=before['runId'],botId='dev')
        assert snap()['dispatches'][0]['dispatchState']=='queued'
        proc.kill();proc.wait();proc=start()
        seen_at=time.time()*1000
        runs=snap()['runs']
        assert len(runs)==1,runs
        assert seen_at<deadline,'restart exceeded the 5s backoff window; host too slow, result inconclusive - rerun'
        state=wait(lambda s:s['turn']['status'] in ('completed','waiting_user','failed'))
        times=query('swarm','SELECT created_at_ms FROM swarm_turn_runs WHERE slot_epoch=2')
        assert len(times)==1 and times[0][0]>=deadline,times
        assert state['runs'][0]==before and state['runs'][1]['rootRunId']==before['rootRunId']
        print('backoff',times[0][0]-proof['finishedAtMs'],'ms, survived restart')
    if args.case=='branch':
        assert state['turn']['status']=='waiting_user',state['turn']
        failure,=call('ReadFailureReports',groupId=group['id'],turnId=turn)['reports']
        assert failure['replacementCandidates']==['dev'],failure
        call('ReplaceRun',groupId=group['id'],turnId=turn,runId=failure['runId'],botId='dev')
        state=wait(lambda s:s['turn']['status']=='waiting_user')
    if args.case=='replace':
        assert state['turn']['status']=='waiting_user',state['turn']
        failure,=call('ReadFailureReports',groupId=group['id'],turnId=turn)['reports']
        assert failure['classification']=='recoverable' and 'audit' in failure['replacementCandidates'],failure
        call('ReplaceRun',groupId=group['id'],turnId=turn,runId=failure['runId'],botId='audit')
        state=wait(lambda s:s['turn']['status'] not in ('pending','running','planning','stopping','verifying','recovering'))
    print(state['turn'])
    for r in state['runs']:
        print(r['botId'],r['runId'],r['terminalReceipt'],r['drainReceipt'])
    shutdown();proc=start()
    assert state==snap()
    assert call(op,**body)['deduplicated']
    expected={'fallback-budget':'partial','peer-revoke':'waiting_user','stage-early':'stopped','stage-late':'stopped','stage-crash':'stopped','stage-stop':'stopped','stage-revoke':'failed','batch-deny':'failed','scope':'failed','stop':'stopped','crash':'waiting_user','gate':'failed','budget':'failed','no-engine':'failed','conflict':'failed','forbid':'failed','revoke':'failed','peer-stop':'stopped','disconnect':'waiting_user','branch':'waiting_user'}.get(args.case,'completed')
    assert state['turn']['status']==expected
    runs=state['runs']
    assert state.get('workspaceTurn',False)==(op=='SubmitWorkspaceTurn')
    assert not query('swarm','SELECT run_id FROM swarm_artifact_intents')
    if args.case=='backoff':
        assert len(runs)==2 and runs[1]['terminalReceipt']['reasonCode']=='OK'
    elif args.case in ('peer-bound','peer-cycle'):
        assert [r['botId'] for r in runs]==['lead','dev','review','dev','lead']
    elif args.case=='permissions':
        assert (repo/'Cargo.toml').read_text()==original.replace('[package]','[package]\n# SwarmBot macOS')
    elif args.case=='unchanged':
        assert (repo/'Cargo.toml').read_text()==original and not query('cow','SELECT run_id FROM bot_runs')
        assert '未变化' in runs[0]['terminalReceipt']['summary']
    elif args.case.startswith('stage-'):
        assert (repo/'Cargo.toml').read_text()==original
        assert runs[0]['terminalReceipt']['reasonCode']==('POLICY_REVOKED' if args.case=='stage-revoke' else 'MANUAL_STOP')
        assert len(query('cow','SELECT run_id FROM bot_runs WHERE finished_at_ms IS NOT NULL'))==int(args.case!='stage-early')
    elif args.case=='peer-revoke':
        assert state['turn']['errorCode']=='PEER_DENIED'
        assert [r['botId'] for r in runs]==['lead','dev','review']
    elif args.case in ('peer','peer-capacity'):
        assert [r['botId'] for r in runs]==['lead','dev','review','audit','review','dev','lead']
    elif args.case=='branch':
        assert len(runs)==3 and sum(r['terminalReceipt']['status']=='completed' for r in runs)==1
        assert [r['slotEpoch'] for r in runs if r['dispatchId']==failure['dispatchId']]==[1,2]
        for r in runs:
            if r['terminalReceipt']['status']=='completed':
                assert r.get('senderModel')=='gpt-6.2-sol',r['runId']
            else:
                assert 'senderModel' not in r and r['terminalReceipt']['reasonCode']=='MODEL_UNAVAILABLE'
    elif args.case=='peer-stop':
        assert [r['botId'] for r in runs]==['lead','dev','review','audit']
        assert runs[-1]['terminalReceipt']['status']=='cancelled'
    elif args.case=='disconnect':
        assert len(runs)==1 and state['turn']['errorCode']=='OUTCOME_UNKNOWN'
        assert state['dispatches'][0]['dispatchState']=='unknown'
    elif args.case in ('fallback','replace','fallback-budget'):
        assert len(runs)==3
        if args.case=='fallback-budget':
            audit,=[r for r in runs if r['botId']=='audit']
            assert audit['terminalReceipt']['reasonCode']=='TOKEN_BUDGET_EXCEEDED'
            reports=call('ReadFailureReports',groupId=group['id'],turnId=turn)['reports']
            assert len(reports)==2 and all(not r['replacementCandidates'] for r in reports)
            reject('STATE_CONFLICT','ReplaceRun',groupId=group['id'],turnId=turn,runId=audit['runId'],botId='dev')
        by={r['botId']:r for r in runs}
        assert by['dev']['terminalReceipt']['reasonCode']=='MODEL_UNAVAILABLE'
        assert by['audit']['slotEpoch']==2 and by['audit']['rootRunId']==by['dev']['runId']
        assert by['review']['slotEpoch']==1
    elif args.case in ('no-engine','budget'):
        assert (repo/'Cargo.toml').read_text()==original
        assert runs[0]['terminalReceipt']['reasonCode']==('ZEROGROKD_REQUIRED' if args.case=='no-engine' else 'TOKEN_BUDGET_EXCEEDED')
    elif args.case in ('forbid','revoke'):
        assert (repo/'Cargo.toml').read_text()==original
        assert runs[0]['terminalReceipt']['reasonCode']==('ARTIFACT_BLOCKED' if args.case=='forbid' else 'POLICY_REVOKED')
    elif args.case=='conflict':
        assert (repo/'Cargo.toml').read_text()==original.replace('[package]','[package]\n# local revision')
        assert (data/'.swarmbot-workspaces'/runs[0]['runId']/'changes.patch').is_file()
    elif args.case=='write':
        assert len(runs)==2 and (repo/'review.md').is_file()
        assert (repo/'Cargo.toml').read_text()==original.replace('[package]','[package]\n# SwarmBot macOS')
    elif args.case in ('multi','planned'):
        assert (repo/'Cargo.toml').read_text()==original
        assert [r['botId'] for r in runs].count('dev')==2
        assert [r['botId'] for r in runs].count('lead')==(2 if args.case=='planned' else 0)
        assert [r['botId'] for r in runs].count('review')==(1 if args.case=='multi' else 0)
        assert all((data/'.swarmbot-workspaces'/r['runId']/'changes.patch').is_file() for r in runs if r['botId']=='dev')
    elif args.case in ('compare','apply','gate','patch-revoke'):
        assert (repo/'Cargo.toml').read_text()==original
        assert len(runs)==(1 if args.case=='gate' else 2)
        assert all(r['terminalReceipt']['outputRef']==r['runId'] for r in runs)
    else:
        assert len(runs)==1
    if args.case not in ('crash','disconnect'):
        assert all(r['drainReceipt']['verdict']=='tree_exited' for r in runs)
    if args.case in ('conflict','apply','compare','gate','forbid','batch-deny','scope','patch-revoke'):
        for r in runs:
            ident=dict(groupId=group['id'],turnId=turn,runId=r['runId'])
            preview=call('WorkspacePatch',action='preview',**ident)
            assert preview['canApply']==(args.case in ('compare','apply','patch-revoke')),preview['report']
            if args.case in ('batch-deny','scope'):
                assert (repo/'Cargo.toml').read_text()==original and not (repo/'review.md').exists()
                if args.case=='batch-deny':
                    assert 'review.md' in preview['patch']
            assert preview['patchId']==r['runId'] and 'Cargo.toml' in preview['patch']
        if args.case=='compare':
            ids=dict(groupId=group['id'],turnId=turn)
            models={d['id']:d['modelKey'].removeprefix('codex:') for d in state['dispatches']}
            expected={r['runId']:models[r['dispatchId']] for r in runs}
            assert {r['runId']:r.get('senderModel') for r in runs}==expected
            history=call('ReadHistory',groupId=group['id'])['items']
            messages=[m for m in history if m.get('runId') in expected]
            snapshot=call('ReadSnapshot',**ids,watchSeqs=[m['seq'] for m in messages])
            for page in (history,snapshot['recentMessages'],snapshot['watchedMessages']):
                assert {m['runId']:m.get('senderModel') for m in page if m.get('runId') in expected}==expected
            preview=call('Delivery',action='preview',**ids)
            for msg in messages:
                full,=call('ReadHistory',groupId=group['id'],runId=msg['runId'])['items']
                assert full['senderModel']==expected[msg['runId']]
                assert '## dev · '+full['senderModel'] in preview['patch']
            assert not Path(preview['path']).exists()
        if args.case=='patch-revoke':
            call('Admin',action='save_details',id='dev',details=dict(permissionMode='chat'))
            assert snap()['workspaceTurn']
            reject('POLICY_REVOKED','WorkspacePatch',**ident,action='confirm',confirm=True,patchId=preview['patchId'],sha256=preview['sha256'])
            assert (repo/'Cargo.toml').read_text()==original and not query('swarm','SELECT id FROM swarm_patch_applies')
        if args.case=='apply':
            confirmation=dict(**ident,action='confirm',confirm=True,patchId=preview['patchId'],sha256=preview['sha256'])
            call('WorkspacePatch',**confirmation)
            shutdown();proc=start()
            assert call('WorkspacePatch',**confirmation)['deduplicated']
            assert (repo/'Cargo.toml').read_text()==original.replace('[package]','[package]\n# SwarmBot macOS')
    print('PASS',args.case)
finally:
    try:
        if engine and engine.poll() is None:
            engine.terminate()
            engine.wait(timeout=10)
    finally:
        try:
            if proc.poll() is None:
                try:
                    shutdown()
                except (AssertionError, subprocess.TimeoutExpired, subprocess.CalledProcessError):
                    if proc.poll() is not None or 'turn' not in globals():
                        raise
                    call('StopTurn',groupId=group['id'],turnId=turn)
                    wait(lambda s:s['turn']['status'] in ('stopped','completed','failed','partial','waiting_user'),20)
                    shutdown()
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
