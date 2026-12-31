import React, { useState } from 'react';
import { Button, Drawer, Modal, Popconfirm, Switch, Radio } from '@arco-design/web-react';
import { Delete, Edit, Plus, Peoples, Refresh, Robot } from '@icon-park/react';
import type { Bot, Group, State } from '../types';
import { BotAvatar } from '../Avatar';
import { GroupFields } from './GroupFields';
import { BotFields } from './BotFields';
import { OpsPanels } from './OpsPanels';
import { editable, validate } from './botConfig';
import { checkBots, type BotCheck } from './botHealth';
import { fetchProviders } from '@renderer/hooks/agent/useModelProviderList';
import type { Draft } from './botConfig';
import { useLabels } from './labels';
import styles from './Manage.module.css';

type Props = {
  mode: 'bots' | 'group';
  groupId?: string;
  projectId?: string;
  initialBotId?: string;
  inline?: boolean;
  data: State;
  onClose: () => void;
  onRefresh?: () => void;
  request: (op: string, body: Record<string, unknown>) => Promise<string | undefined>;
  onStart: (kind: 'bot' | 'group', id: string) => void;
};

/** Open bot management or edit a single group in the current workbench. */
export function Manage(props: Props): React.ReactElement {
  return (
    <Settings
      key={JSON.stringify([
        props.mode,
        props.groupId,
        props.groupId === undefined ? props.projectId : undefined,
        props.initialBotId,
        props.inline,
      ])}
      {...props}
    />
  );
}

function Settings({
  mode,
  groupId,
  projectId,
  initialBotId,
  inline,
  data,
  onClose,
  onRefresh,
  request,
  onStart,
}: Props) {
  const t = useLabels();
  const { bots, groups } = data;
  const current = groups.find((g) => g.id === groupId);
  const [original] = useState(current);
  const [group, setGroup] = useState<Omit<Group, 'id'>>(() =>
    original
      ? // Former coordinators become ordinary members; groups no longer have a lead.
        {
          ...original,
          ownerId: '',
          memberIds: Array.from(new Set([original.ownerId, ...original.memberIds].filter(Boolean))),
        }
      : { projectId, name: '', ownerId: '', memberIds: [] }
  );
  const project = data.projects.find((p) => p.id === group.projectId);
  const projectName = project?.name || group.projectId || t.unbound;
  const [filter, setFilter] = useState('all');
  const [botsSection, setBotsSection] = useState<'list' | 'ops'>('list');
  const initialBot = mode === 'bots' && initialBotId ? bots.find((b) => b.id === initialBotId) : undefined;
  const [source, setSource] = useState<Bot | undefined>(initialBot);
  const [draft, setDraft] = useState<Draft | undefined>(() => (initialBot ? editable(initialBot) : undefined));
  const [fullConfirmed, setFullConfirmed] = useState(() => (initialBot ? initialBot.permissionMode === 'full' : true));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [saved, setSaved] = useState(false);
  const [manageBots, setManageBots] = useState(false);
  const [inviting, setInviting] = useState(Boolean(group.memberIds.length));
  const available = bots.filter((b) => b.enabled);
  const ids = new Set(available.map((b) => b.id));
  const [checks, setChecks] = useState<Map<string, BotCheck>>();
  const [checking, setChecking] = useState(false);
  const checkFor = (b: Bot) => {
    const result = checks?.get(b.id);
    return result?.updatedAt === b.updatedAt ? result : undefined;
  };
  const status = (b: Bot) => (b.enabled ? (checkFor(b)?.state ?? 'unknown') : 'unavailable');
  const filtered = bots.filter((b) => filter === 'all' || status(b) === filter);
  const scan = async () => {
    if (checking) return;
    setChecking(true);
    setError('');
    try {
      setChecks(await checkBots(bots, Boolean(project && !project.removed), t));
    } catch (err) {
      setChecks(undefined);
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setChecking(false);
    }
  };
  const membershipValid =
    group.memberIds.every((id) => ids.has(id)) && new Set(group.memberIds).size === group.memberIds.length;
  const listing = mode === 'bots' && !draft;
  const changed =
    groupId !== undefined &&
    (!current ||
      !original ||
      current.projectId !== original.projectId ||
      current.name !== original.name ||
      current.ownerId !== original.ownerId ||
      JSON.stringify(current.memberIds) !== JSON.stringify(original.memberIds));
  const title =
    mode === 'group'
      ? groupId !== undefined
        ? t.editGroup
        : t.createGroup
      : listing
        ? t.bots
        : source
          ? t.editBot
          : t.create;

  function edit(bot?: Bot) {
    setError('');
    setSource(bot);
    setFullConfirmed(bot ? bot.permissionMode === 'full' : false);
    setDraft(bot ? editable(bot) : { name: '', agent: 'pi', enabled: true, routingPrompt: '', permissionMode: 'chat' });
  }

  function close() {
    if (busy) return;
    if (draft) {
      if (!inline && initialBotId) {
        onClose();
        return;
      }
      setDraft(undefined);
      setSource(undefined);
      setError('');
    } else {
      onClose();
    }
  }

  async function run(action: () => Promise<void>) {
    if (busy) return;
    setBusy(true);
    setError('');
    try {
      await action();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function saveBot() {
    if (!draft) return;
    if (source && !bots.some((b) => b.id === source.id && b.updatedAt === source.updatedAt)) throw new Error(t.changed);
    const problem = validate(draft, t, fullConfirmed);
    if (problem) throw new Error(problem);
    if (draft.agent === 'direct' && draft.enabled) {
      const provider = (await fetchProviders()).find((p) => p.id === draft.providerId && p.enabled !== false);
      if (
        !provider ||
        !draft.model ||
        !provider.models?.includes(draft.model) ||
        provider.model_enabled?.[draft.model] === false
      ) {
        throw new Error(t.directRequired);
      }
    }
    if (!source && bots.some((b) => b.id === draft.id)) throw new Error(t.invalidId);
    const bot = { ...draft, name: draft.name.trim(), routingPrompt: draft.routingPrompt.trim() };
    await request(source ? 'updateBot' : 'createBot', { bot });
    if (!inline && initialBotId) {
      onClose();
      return;
    }
    setDraft(undefined);
    setSource(undefined);
  }

  async function saveGroup(start: boolean) {
    const { ownerId, memberIds } = group;
    const name = group.name.trim();
    if (changed) throw new Error(t.changed);
    if (!name || !membershipValid) {
      throw new Error(t.groupInvalid);
    }
    const value = { name, ownerId, memberIds, projectId: group.projectId };
    const createdId =
      groupId === undefined
        ? await request('createGroup', { group: value })
        : await request('updateGroup', { group: { ...value, id: groupId } });
    setSaved(true);
    const id = groupId ?? createdId;
    if (start && !id) throw new Error(t.missingId);
    onClose();
    if (start && id) onStart('group', id);
  }

  const footer = (
    <div className={styles.actions}>
      <Button disabled={busy} onClick={close}>
        {listing || saved ? t.close : t.cancel}
      </Button>
      {listing && (
        <Button type='primary' disabled={busy} icon={<Plus size={14} fill='currentColor' />} onClick={() => edit()}>
          {t.create}
        </Button>
      )}
      {draft && (
        <Button type='primary' loading={busy} onClick={() => void run(saveBot)}>
          {t.save}
        </Button>
      )}
      {mode === 'group' && !saved && (
        <>
          <Button disabled={busy || changed} onClick={() => void run(() => saveGroup(false))}>
            {t.save}
          </Button>
          <Button type='primary' disabled={busy || changed} onClick={() => void run(() => saveGroup(true))}>
            {t.saveStart}
          </Button>
        </>
      )}
    </div>
  );

  if (manageBots)
    return (
      <Manage
        mode='bots'
        projectId={group.projectId}
        data={data}
        request={request}
        onRefresh={onRefresh}
        onClose={() => setManageBots(false)}
        onStart={onStart}
      />
    );
  const heading = (
    <div className={styles.heading}>
      {draft ? (
        <BotAvatar bot={draft} size={42} />
      ) : (
        <span className={styles.symbol}>{listing ? <Robot /> : <Peoples />}</span>
      )}
      <div className={styles.info}>
        <strong>{title}</strong>
        <div className={styles.hint}>
          {t.project} · {projectName}
          {draft?.name && ' / ' + draft.name}
        </div>
      </div>
    </div>
  );
  if (draft)
    return (
      <Drawer
        visible
        focusLock
        width='min(590px, 100vw)'
        className={styles.drawer}
        title={heading}
        footer={
          <>
            {error && (
              <div role='alert' className={styles.warning}>
                {error}
              </div>
            )}
            {footer}
          </>
        }
        onCancel={close}
        maskClosable={false}
        closable={!busy}
      >
        <div
          ref={(node) => {
            if (node) node.inert = busy;
          }}
        >
          <BotFields
            bot={draft}
            bots={bots}
            editing={!!source}
            fullConfirmed={fullConfirmed}
            onFullConfirmChange={setFullConfirmed}
            change={(patch) => {
              setError('');
              setDraft({ ...draft, ...patch });
            }}
          />
        </div>
      </Drawer>
    );
  const listContent = listing && (
    <>
      <div className={styles.toolbar}>
        <Radio.Group
          size='small'
          type='button'
          value={botsSection}
          onChange={(v) => setBotsSection(v as 'list' | 'ops')}
        >
          <Radio value='list'>{t.opsTabBots}</Radio>
          <Radio value='ops'>{t.opsTabOps}</Radio>
        </Radio.Group>
        <span className={styles.info} />
        {botsSection === 'list' && (
          <Button size='small' loading={checking} icon={<Refresh size={13} />} onClick={() => void scan()}>
            {t.checkBots}
          </Button>
        )}
        {inline && (
          <Button
            type='primary'
            size='small'
            disabled={busy}
            icon={<Plus size={14} fill='currentColor' />}
            onClick={() => edit()}
          >
            {t.create}
          </Button>
        )}
      </div>
      {botsSection === 'ops' ? (
        <OpsPanels data={data} onRefresh={onRefresh} />
      ) : (
        <>
          <div className={styles.filterBar}>
            <Radio.Group size='small' type='button' value={filter} onChange={setFilter}>
              <Radio value='all'>
                {t.all} · {bots.length}
              </Radio>
              <Radio value='ready'>
                {t.ready} · {bots.filter((b) => status(b) === 'ready').length}
              </Radio>
              <Radio value='unavailable'>
                {t.unavailable} · {bots.filter((b) => status(b) === 'unavailable').length}
              </Radio>
              <Radio value='unknown'>
                {checks ? t.pendingCheck : t.unchecked} · {bots.filter((b) => status(b) === 'unknown').length}
              </Radio>
            </Radio.Group>
          </div>
          <div className={styles.hint}>{t.checkDetail}</div>
          {!filtered.length && <div className={styles.empty}>{bots.length ? t.noResults : t.empty}</div>}
          {filtered.map((bot) => (
            <div key={bot.id} className={styles.row}>
              <BotAvatar bot={bot} size={40} />
              <div className={styles.info}>
                <strong>{bot.name}</strong>
                <span
                  className={styles.badge}
                  data-ready={status(bot) === 'ready'}
                  data-state={bot.enabled ? status(bot) : undefined}
                >
                  {!bot.enabled
                    ? t.disabled
                    : !checkFor(bot)
                      ? t.unchecked
                      : status(bot) === 'unknown'
                        ? t.pendingCheck
                        : status(bot) === 'ready'
                          ? t.ready
                          : t.unavailable}
                </span>
                <div className={styles.hint}>
                  {[bot.id, bot.agent === 'direct' ? t.direct : bot.agent, bot.model].filter(Boolean).join(' · ')}
                </div>
                {bot.enabled && checkFor(bot) && <div className={styles.hint}>{checkFor(bot)?.detail}</div>}
              </div>
              <Switch
                size='small'
                aria-label={`${t.enabled} ${bot.name}`}
                checked={bot.enabled}
                onChange={(enabled) =>
                  void run(async () => {
                    await request('updateBot', { bot: { ...editable(bot), enabled } });
                  })
                }
              />
              <Button
                size='small'
                type='outline'
                disabled={!bot.enabled}
                onClick={() => {
                  onClose();
                  onStart('bot', bot.id);
                }}
              >
                {t.start}
              </Button>
              <Button size='small' type='text' icon={<Edit size={14} />} onClick={() => edit(bot)}>
                {t.edit}
              </Button>
              <Popconfirm
                title={t.confirm}
                focusLock
                autoFocus
                escToClose
                okButtonProps={{ status: 'danger' }}
                content={
                  <div className={styles.heading}>
                    <BotAvatar bot={bot} size={32} />
                    <div className={styles.info}>
                      <strong>{bot.name}</strong>
                      <div className={styles.hint}>{bot.id}</div>
                    </div>
                  </div>
                }
                okText={t.remove}
                cancelText={t.cancel}
                onOk={() =>
                  run(async () => {
                    await request('deleteBot', { id: bot.id });
                  })
                }
              >
                <Button size='small' type='text' status='danger' icon={<Delete size={14} />}>
                  {t.remove}
                </Button>
              </Popconfirm>
            </div>
          ))}
        </>
      )}
    </>
  );
  if (inline && mode === 'bots')
    return (
      <div>
        {error && (
          <div role='alert' className={styles.warning}>
            {error}
          </div>
        )}
        <div
          key={mode}
          ref={(node) => {
            if (node) node.inert = busy;
          }}
        >
          {listContent}
        </div>
      </div>
    );
  return (
    <Modal
      className={styles.dialog}
      focusLock
      visible
      title={heading}
      footer={footer}
      onCancel={close}
      maskClosable={false}
      closable={!busy}
      style={{ width: mode === 'group' ? 480 : 680, maxWidth: '94vw' }}
    >
      {(error || (mode === 'group' && changed)) && (
        <div role='alert' className={styles.warning}>
          {error || t.changed}
        </div>
      )}
      <div
        key={mode}
        className={styles.body}
        ref={(node) => {
          if (node) node.inert = busy || saved;
        }}
      >
        {listContent}
        {mode === 'group' && !changed && (
          <GroupFields
            membershipValid={membershipValid}
            inviting={inviting}
            setInviting={setInviting}
            group={group}
            bots={bots}
            available={available}
            isEditing={groupId !== undefined}
            projects={data.projects.filter((p) => !p.removed)}
            onChooseWorkspace={() =>
              void run(async () => {
                const picked = await window.swarm?.choose();
                if (!picked) return;
                const createdProjectId = await request('addProject', { directory: picked.ref });
                if (createdProjectId) {
                  setGroup((prev) => ({ ...prev, projectId: createdProjectId }));
                }
              })
            }
            manage={() => setManageBots(true)}
            change={(value) => {
              setGroup(value);
              setError('');
            }}
          />
        )}
      </div>
    </Modal>
  );
}
