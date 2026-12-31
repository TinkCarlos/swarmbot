import React, { useEffect, useRef, useState } from 'react';
import { Button, Checkbox, Input, InputNumber, Select, Switch, Tabs } from '@arco-design/web-react';
import { useTranslation } from 'react-i18next';
import { callCollab } from '../review/reviewApi';
import type {
  DirectSubmitData,
  Directory,
  State,
  StopSelectionData,
  WorkbenchAccessData,
  WorkbenchAgentOptionsData,
  WorkbenchDiagnoseData,
  WorkbenchHealthData,
  WorkbenchImportData,
  WorkbenchOnboardingData,
  WorkbenchSettingsData,
  WorkbenchUpdateData,
} from '../types';
import { useLabels } from './labels';
import styles from './Manage.module.css';

type Props = {
  data: State;
  onRefresh?: () => void;
};

export function OpsPanels({ data, onRefresh }: Props): React.ReactElement {
  const zh = !useTranslation().i18n.language || useTranslation().i18n.language.startsWith('zh');
  const tr = (cn: string, en: string) => (zh ? cn : en);

  const labels = useLabels();
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null);

  // Health & Agent options & Test dispatch
  const [health, setHealth] = useState<WorkbenchHealthData['health'] | null>(null);
  const [agentOptions, setAgentOptions] = useState<WorkbenchAgentOptionsData | null>(null);
  const [testBotId, setTestBotId] = useState(() => data.bots[0]?.id ?? '');
  const [testTask, setTestTask] = useState('');
  const [testDir, setTestDir] = useState<Directory | null>(null);
  const [testResult, setTestResult] = useState<DirectSubmitData | null>(null);

  // Settings & GC
  const [pluginEnabled, setPluginEnabled] = useState(true);
  const [executionV5, setExecutionV5] = useState(() => Boolean(data.settings?.executionV5));
  const [allEnabled, setAllEnabled] = useState<boolean | undefined>(undefined);
  const [locale, setLocale] = useState<'zh' | 'en'>(zh ? 'zh' : 'en');
  const [theme, setTheme] = useState<'system' | 'light' | 'dark'>('system');
  const [autoUpdate, setAutoUpdate] = useState(false);
  const [maxGlobal, setMaxGlobal] = useState(10);
  const [maxEngine, setMaxEngine] = useState(6);
  const [maxBot, setMaxBot] = useState(5);
  const [maxRetained, setMaxRetained] = useState(500);
  const [cancelActiveRuns, setCancelActiveRuns] = useState(false);
  const [settingsResult, setSettingsResult] = useState<WorkbenchSettingsData | null>(null);
  const [diagnoseData, setDiagnoseData] = useState<WorkbenchDiagnoseData | null>(null);
  const [dirtySettings, setDirtySettings] = useState<Set<string>>(() => new Set());
  const diagnoseRef = useRef<HTMLDivElement | null>(null);
  const markDirty = (key: string) =>
    setDirtySettings((prev) => {
      if (prev.has(key)) return prev;
      const next = new Set(prev);
      next.add(key);
      return next;
    });

  useEffect(() => {
    if (data.settings?.executionV5 !== undefined) {
      setExecutionV5(Boolean(data.settings.executionV5));
    }
  }, [data.settings?.executionV5]);

  useEffect(() => {
    if (diagnoseData?.diagnostics) {
      diagnoseRef.current?.scrollIntoView?.({ block: 'nearest' });
    }
  }, [diagnoseData?.diagnostics]);

  // Import & Onboarding
  const [importData, setImportData] = useState<WorkbenchImportData | null>(null);
  const [importSelection, setImportSelection] = useState<string[]>([]);
  const [onboarding, setOnboarding] = useState<WorkbenchOnboardingData['onboarding'] | null>(null);
  const [installTools, setInstallTools] = useState<string[]>([]);

  // Access, Update, StopSelection
  const [accessData, setAccessData] = useState<WorkbenchAccessData | null>(null);
  const [updateData, setUpdateData] = useState<WorkbenchUpdateData | null>(null);
  const [stopKind, setStopKind] = useState<'all' | 'project' | 'session'>('all');
  const [stopRef, setStopRef] = useState('');
  const [stopPreview, setStopPreview] = useState<StopSelectionData | null>(null);

  const runOp = async (fn: () => Promise<void>) => {
    if (busy) return;
    setBusy(true);
    setFeedback(null);
    try {
      await fn();
    } catch (err) {
      setFeedback({ kind: 'err', text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };

  const checkHealth = () =>
    runOp(async () => {
      const res = await callCollab<WorkbenchHealthData>('workbenchHealth', {});
      if (res.ok === false) throw new Error(`${res.code}: ${res.error}`);
      setHealth(res.data.health ?? []);
    });

  const refreshAgentOptions = () =>
    runOp(async () => {
      const res = await callCollab<WorkbenchAgentOptionsData>('workbenchAgentOptions', {});
      if (res.ok === false) throw new Error(`${res.code}: ${res.error}`);
      setAgentOptions(res.data);
    });

  const submitTestDispatch = () =>
    runOp(async () => {
      if (!testBotId || !testTask.trim()) {
        throw new Error(tr('请选择 Bot 并输入测试任务', 'Select a bot and enter a test task'));
      }
      const res = await callCollab<DirectSubmitData>(
        'workbenchTestDispatch',
        {
          botId: testBotId,
          task: testTask.trim(),
          ...(testDir ? { directory: testDir.ref } : {}),
        },
        crypto.randomUUID()
      );
      if (res.ok === false) throw new Error(`${res.code}: ${res.error}`);
      setTestResult(res.data);
      setFeedback({ kind: 'ok', text: `${res.data.directTurnId} · ${res.data.status}` });
    });

  const saveSettings = () =>
    runOp(async () => {
      const needsV4 =
        executionV5 &&
        (data.settings?.groupEngineV2 === false || !data.settings?.dispatchV4 || !data.settings?.executionV4);
      const body: Record<string, unknown> = {
        executionV5,
        ...(needsV4 ? { groupEngineV2: true, dispatchV4: true, executionV4: true } : {}),
        ...(dirtySettings.has('pluginEnabled') ? { pluginEnabled } : {}),
        ...(dirtySettings.has('allEnabled') && allEnabled !== undefined ? { allEnabled } : {}),
        ...(dirtySettings.has('locale') ? { locale } : {}),
        ...(dirtySettings.has('theme') ? { theme } : {}),
        ...(dirtySettings.has('autoUpdate') ? { autoUpdate } : {}),
        ...(dirtySettings.has('maxConcurrentGlobal') ? { maxConcurrentGlobal: maxGlobal } : {}),
        ...(dirtySettings.has('maxConcurrentPerEngine') ? { maxConcurrentPerEngine: maxEngine } : {}),
        ...(dirtySettings.has('maxConcurrentPerBot') ? { maxConcurrentPerBot: maxBot } : {}),
        ...(dirtySettings.has('maxRunsRetained') ? { maxRunsRetained: maxRetained } : {}),
        ...(dirtySettings.has('cancelActiveRuns') ? { cancelActiveRuns } : {}),
      };
      const res = await callCollab<WorkbenchSettingsData>('workbenchUpdateSettings', body);
      if (res.ok === false) throw new Error(`${res.code}: ${res.error}`);
      setDirtySettings(new Set());
      setSettingsResult(res.data);
      setFeedback({
        kind: 'ok',
        text: tr(
          `设置已保存 (修订 ${res.data.settings.revision})`,
          `Settings saved (rev ${res.data.settings.revision})`
        ),
      });
      onRefresh?.();
    });

  const previewDiagnose = () =>
    runOp(async () => {
      const res = await callCollab<WorkbenchDiagnoseData>('workbenchDiagnose', { runGc: false });
      if (res.ok === false) throw new Error(`${res.code}: ${res.error}`);
      setDiagnoseData(res.data);
    });

  const executeGc = () =>
    runOp(async () => {
      const token = diagnoseData?.gcPreview?.token;
      if (!token) return;
      const res = await callCollab<WorkbenchDiagnoseData>('workbenchDiagnose', {
        runGc: true,
        previewToken: token,
      });
      if (res.ok === false) throw new Error(`${res.code}: ${res.error}`);
      setDiagnoseData(res.data);
      setFeedback({
        kind: 'ok',
        text: tr(
          `GC 已清理 ${res.data.gcResult?.collectedTrees ?? 0} 棵运行树`,
          `GC collected ${res.data.gcResult?.collectedTrees ?? 0} trees`
        ),
      });
    });

  const previewImport = () =>
    runOp(async () => {
      const res = await callCollab<WorkbenchImportData>('workbenchImportPreview', {});
      if (res.ok === false) throw new Error(`${res.code}: ${res.error}`);
      setImportData(res.data);
      const readyIds = (res.data.rows ?? [])
        .filter((r) => r.status === 'ready' && r.id)
        .map((r) => r.id as string);
      setImportSelection(readyIds);
    });

  const applyImport = () =>
    runOp(async () => {
      if (!importData?.batchId || !importData.sourceSha || !importData.localRev) return;
      const res = await callCollab<WorkbenchImportData>('workbenchImportApply', {
        batchId: importData.batchId,
        sourceSha: importData.sourceSha,
        localRev: importData.localRev,
        selection: importSelection,
        confirm: true,
      });
      if (res.ok === false) throw new Error(`${res.code}: ${res.error}`);
      setImportData(res.data);
      setFeedback({
        kind: 'ok',
        text: tr(
          `已导入 ${res.data.importedCount ?? 0} 个 Bot`,
          `Imported ${res.data.importedCount ?? 0} bots`
        ),
      });
      onRefresh?.();
    });

  const runOnboarding = (action: 'status' | 'detect' | 'install' | 'dismiss') =>
    runOp(async () => {
      const body: Record<string, unknown> = { action };
      if (action === 'install') {
        if (!installTools.length) {
          throw new Error(tr('请先选择至少一个工具', 'Select at least one tool'));
        }
        body.tools = installTools;
      }
      if (action === 'dismiss') body.dismissed = true;
      const res = await callCollab<WorkbenchOnboardingData>('workbenchOnboarding', body);
      if (res.ok === false) throw new Error(`${res.code}: ${res.error}`);
      setOnboarding(res.data.onboarding);
      if (action === 'detect') onRefresh?.();
    });

  const runAccess = (action: 'status' | 'open' | 'close') =>
    runOp(async () => {
      setAccessData(null);
      const res = await callCollab<WorkbenchAccessData>('workbenchAccess', { action });
      if (res.ok === false) {
        if (res.code === 'WEBUI_PROXY_REQUIRED') throw new Error(labels.checkAccess + ' ' + res.error);
        throw new Error(`${res.code}: ${res.error}`);
      }
      setAccessData(res.data);
    });

  const runUpdate = (action: 'checkUpdate' | 'installUpdate' | 'readUiChunk' | 'reload') =>
    runOp(async () => {
      const res = await callCollab<WorkbenchUpdateData>('workbenchUpdate', { action });
      if (res.ok === false) throw new Error(`${res.code}: ${res.error}`);
      setUpdateData(res.data);
    });

  const previewBatchStop = () =>
    runOp(async () => {
      const res = await callCollab<StopSelectionData>('stopSelection', {
        kind: stopKind,
        ...(stopKind !== 'all' && stopRef.trim() ? { ref: stopRef.trim() } : {}),
        confirm: false,
      });
      if (res.ok === false) throw new Error(`${res.code}: ${res.error}`);
      setStopPreview(res.data);
    });

  const confirmBatchStop = () =>
    runOp(async () => {
      if (!stopPreview?.selectionDigest) return;
      const res = await callCollab<StopSelectionData>(
        'stopSelection',
        {
          kind: stopKind,
          ...(stopKind !== 'all' && stopRef.trim() ? { ref: stopRef.trim() } : {}),
          selectionDigest: stopPreview.selectionDigest,
          confirm: true,
        },
        crypto.randomUUID()
      );
      if (res.ok === false) throw new Error(`${res.code}: ${res.error}`);
      setStopPreview(res.data);
      setFeedback({
        kind: 'ok',
        text: tr(
          `批停已确认，停止运行数：${res.data.cancelledRunIds?.length ?? 0}`,
          `Batch stop confirmed (${res.data.cancelledRunIds?.length ?? 0} runs)`
        ),
      });
    });

  return (
    <div className={styles.stack} data-testid='ops-panels'>
      {feedback && (
        <div
          role={feedback.kind === 'err' ? 'alert' : 'status'}
          className={feedback.kind === 'err' ? styles.warning : styles.hint}
          style={
            feedback.kind === 'ok'
              ? {
                  padding: '6px 10px',
                  borderRadius: 6,
                  color: 'var(--success, #00b42a)',
                  background: 'color-mix(in srgb, var(--success, #00b42a) 10%, transparent)',
                }
              : undefined
          }
        >
          {feedback.text}
        </div>
      )}

      <Tabs className={styles.tabs} defaultActiveTab='health' destroyOnHide={false} onChange={() => setFeedback(null)}>
        <Tabs.TabPane key='health' title={tr('健康与测试', 'Health & Test')}>
          <div className={styles.stack}>
            <div className={styles.row}>
              <Button size='small' loading={busy} onClick={() => void checkHealth()}>
                {tr('检查 Bot 健康', 'Check Bot Health')}
              </Button>
              <Button size='small' loading={busy} onClick={() => void refreshAgentOptions()}>
                {tr('刷新引擎能力', 'Refresh Agent Options')}
              </Button>
            </div>
            {health && (
              <div className={styles.stack} data-testid='ops-health-list'>
                {health.map((h) => (
                  <div key={h.id} className={styles.row}>
                    <div className={styles.info}>
                      <strong>{h.name}</strong> ({h.agent} · {h.permissionMode})
                      <div className={styles.hint}>
                        {h.pathStatus} · {h.loginStatus}
                        {h.path ? ` · ${h.path}` : ''}
                      </div>
                    </div>
                    <span className={styles.badge} data-ready={h.enabled}>
                      {h.enabled ? tr('启用', 'Enabled') : tr('停用', 'Disabled')}
                    </span>
                  </div>
                ))}
              </div>
            )}
            {agentOptions && (
              <div className={styles.hint} data-testid='ops-agent-options'>
                {agentOptions.agents
                  .map(
                    (a) =>
                      `${a.agent}[ctx:${a.supportsContextWindow ? 'Y' : 'N'},eff:${a.supportsReasoningEffort ? 'Y' : 'N'},spd:${a.supportsSpeedMode ? 'Y' : 'N'}]`
                  )
                  .join(' · ')}
              </div>
            )}
            <strong>{tr('测试派发', 'Test Dispatch')}</strong>
            <div className={styles.grid}>
              <Select
                aria-label={tr('测试目标 Bot', 'Test Bot')}
                placeholder={tr('选择 Bot', 'Select Bot')}
                value={testBotId || undefined}
                onChange={(v) => setTestBotId(String(v))}
                options={data.bots.map((b) => ({ label: `${b.name} (${b.id})`, value: b.id }))}
              />
              <Button
                size='small'
                onClick={async () => {
                  const chosen = await window.swarm?.choose?.();
                  if (chosen) setTestDir(chosen);
                }}
              >
                {testDir ? testDir.label : tr('选择工作区（可选）', 'Choose folder (optional)')}
              </Button>
            </div>
            <Input.TextArea
              aria-label={tr('测试任务内容', 'Test Task')}
              rows={2}
              placeholder={tr('输入测试任务说明…', 'Enter test task…')}
              value={testTask}
              onChange={setTestTask}
            />
            <div className={styles.actions}>
              <Button type='primary' size='small' loading={busy} onClick={() => void submitTestDispatch()}>
                {tr('发起测试派发', 'Run Test Dispatch')}
              </Button>
            </div>
            {testResult && (
              <div className={styles.hint} data-testid='ops-test-result'>
                {testResult.directTurnId} · {testResult.runId} · {testResult.status}
              </div>
            )}
          </div>
        </Tabs.TabPane>

        <Tabs.TabPane key='settings' title={tr('设置与诊断 GC', 'Settings & GC')}>
          <div className={styles.stack}>
            <div className={styles.row}>
              <strong className={styles.info}>
                {tr('v5 受控执行与预算引擎 (executionV5)', 'v5 Controlled Execution & Budget')}
              </strong>
              <Switch
                data-testid='ops-execution-v5-switch'
                aria-label={tr('v5 受控执行与预算引擎', 'v5 Controlled Execution & Budget')}
                checked={executionV5}
                onChange={setExecutionV5}
              />
            </div>
            <div className={styles.row}>
              <strong className={styles.info}>{tr('协作总开关 (pluginEnabled)', 'Collaboration Global Switch')}</strong>
              <Switch
                aria-label={tr('协作总开关', 'Global plugin switch')}
                checked={pluginEnabled}
                onChange={(v) => {
                  markDirty('pluginEnabled');
                  setPluginEnabled(v);
                }}
              />
            </div>
            <div className={styles.row}>
              <strong className={styles.info}>{tr('禁用时停止活跃任务', 'Cancel active runs when disabling')}</strong>
              <Switch
                checked={cancelActiveRuns}
                onChange={(v) => {
                  markDirty('cancelActiveRuns');
                  setCancelActiveRuns(v);
                }}
              />
            </div>
            <div className={styles.grid}>
              <div>
                {tr('全部 Bot 开关', 'Batch all bots')}
                <Select
                  aria-label={tr('全部 Bot 开关', 'Batch all bots')}
                  value={allEnabled === undefined ? '' : String(allEnabled)}
                  onChange={(v) => {
                    markDirty('allEnabled');
                    setAllEnabled(v === '' ? undefined : v === 'true');
                  }}
                  options={[
                    { value: '', label: tr('保持不变', 'Unchanged') },
                    { value: 'true', label: tr('全部启用', 'Enable all') },
                    { value: 'false', label: tr('全部停用', 'Disable all') },
                  ]}
                />
              </div>
              <div>
                {tr('界面语言', 'Locale')}
                <Select
                  aria-label={tr('界面语言', 'Locale')}
                  value={locale}
                  onChange={(v) => {
                    markDirty('locale');
                    setLocale(v as 'zh' | 'en');
                  }}
                  options={[
                    { value: 'zh', label: '中文 (zh)' },
                    { value: 'en', label: 'English (en)' },
                  ]}
                />
              </div>
              <div>
                {tr('主题', 'Theme')}
                <Select
                  value={theme}
                  onChange={(v) => {
                    markDirty('theme');
                    setTheme(v as 'system' | 'light' | 'dark');
                  }}
                  options={[
                    { value: 'system', label: 'System' },
                    { value: 'light', label: 'Light' },
                    { value: 'dark', label: 'Dark' },
                  ]}
                />
              </div>
              <div>
                {tr('全局并发上限 (1-50)', 'Global Concurrency (1-50)')}
                <InputNumber
                  aria-label={tr('全局并发上限', 'Global Concurrency')}
                  min={1}
                  max={50}
                  value={maxGlobal}
                  onChange={(v) => {
                    if (v != null) {
                      markDirty('maxConcurrentGlobal');
                      setMaxGlobal(v);
                    }
                  }}
                />
              </div>
              <div>
                {tr('每引擎并发上限 (1-30)', 'Per-Engine Concurrency (1-30)')}
                <InputNumber
                  aria-label={tr('每引擎并发上限', 'Per-Engine Concurrency')}
                  min={1}
                  max={30}
                  value={maxEngine}
                  onChange={(v) => {
                    if (v != null) {
                      markDirty('maxConcurrentPerEngine');
                      setMaxEngine(v);
                    }
                  }}
                />
              </div>
              <div>
                {tr('每 Bot 并发上限 (1-5)', 'Per-Bot Concurrency (1-5)')}
                <InputNumber
                  aria-label={tr('每 Bot 并发上限', 'Per-Bot Concurrency')}
                  min={1}
                  max={5}
                  value={maxBot}
                  onChange={(v) => {
                    if (v != null) {
                      markDirty('maxConcurrentPerBot');
                      setMaxBot(v);
                    }
                  }}
                />
              </div>
              <div>
                {tr('保留历史树上限 (20-5000)', 'Retained Runs (20-5000)')}
                <InputNumber
                  aria-label={tr('保留历史树上限', 'Retained Runs')}
                  min={20}
                  max={5000}
                  value={maxRetained}
                  onChange={(v) => {
                    if (v != null) {
                      markDirty('maxRunsRetained');
                      setMaxRetained(v);
                    }
                  }}
                />
              </div>
            </div>
            <div className={styles.row}>
              <Checkbox
                checked={autoUpdate}
                onChange={(v) => {
                  markDirty('autoUpdate');
                  setAutoUpdate(v);
                }}
              >
                {tr('允许自动检查更新', 'Auto check updates')}
              </Checkbox>
              <span className={styles.info} />
              <Button type='primary' size='small' loading={busy} onClick={() => void saveSettings()}>
                {tr('保存全局设置', 'Save Settings')}
              </Button>
            </div>
            {settingsResult && (
              <div className={styles.hint} data-testid='ops-settings-result'>
                rev {settingsResult.settings.revision} · affected {settingsResult.affectedBotsCount}
              </div>
            )}

            <strong>{tr('整树诊断与安全 GC', 'Diagnostics & Safe Whole-Tree GC')}</strong>
            <div className={styles.row}>
              <Button size='small' loading={busy} onClick={() => void previewDiagnose()}>
                {tr('诊断预览 (Dry Run)', 'Diagnose Preview')}
              </Button>
              {diagnoseData?.gcPreview?.token && (
                <Button size='small' status='danger' loading={busy} onClick={() => void executeGc()}>
                  {tr('确认执行 GC 清理', 'Confirm GC Clean')}
                </Button>
              )}
            </div>
            {diagnoseData?.diagnostics && (
              <div ref={diagnoseRef} className={styles.hint} data-testid='ops-diagnose-result'>
                SQLite {diagnoseData.diagnostics.sqliteVersion} · {diagnoseData.diagnostics.journalMode} · active{' '}
                {diagnoseData.diagnostics.activeTrees}/{diagnoseData.diagnostics.totalTrees} · eligible{' '}
                {diagnoseData.gcPreview?.eligibleTrees ?? 0} · protected{' '}
                {diagnoseData.gcPreview?.protectedTrees ?? 0}
              </div>
            )}
          </div>
        </Tabs.TabPane>

        <Tabs.TabPane key='import' title={tr('导入与引导', 'Import & Onboarding')}>
          <div className={styles.stack}>
            <strong>{tr('Antigravity 只读导入', 'Antigravity Read-Only Import')}</strong>
            <div className={styles.row}>
              <Button size='small' loading={busy} onClick={() => void previewImport()}>
                {tr('预览 Antigravity 配置', 'Preview Antigravity Bots')}
              </Button>
              {importData?.batchId && importData.status !== 'applied' && (
                <Button type='primary' size='small' loading={busy} onClick={() => void applyImport()}>
                  {tr('确认导入选中项', 'Apply Selected Import')}
                </Button>
              )}
            </div>
            {importData && (
              <div className={styles.stack} data-testid='ops-import-result'>
                {importData.found === false ? (
                  <div className={styles.hint}>{tr('未检测到可导入的 Antigravity 配置', 'No Antigravity bots.json found')}</div>
                ) : (
                  <>
                    <div className={styles.hint}>
                      batch {importData.batchId?.slice(0, 8)} · rows {importData.rows.length}
                    </div>
                    {importData.rows.map((row) => (
                      <div key={row.number} className={styles.row}>
                        {row.status === 'ready' && row.id ? (
                          <Checkbox
                            checked={importSelection.includes(row.id)}
                            onChange={(checked) =>
                              setImportSelection((prev) =>
                                checked ? [...prev, row.id!] : prev.filter((id) => id !== row.id)
                              )
                            }
                          >
                            #{row.number} {row.name || row.id} ({row.agent})
                          </Checkbox>
                        ) : (
                          <span>
                            #{row.number} {row.name || row.id || '-'} · {row.status}
                            {row.reason ? ` (${row.reason})` : ''}
                          </span>
                        )}
                      </div>
                    ))}
                  </>
                )}
              </div>
            )}

            <strong>{tr('首用引导助手', 'Onboarding Assistant')}</strong>
            <div className={styles.row}>
              <Button size='small' loading={busy} onClick={() => void runOnboarding('status')}>
                {tr('查看引导状态', 'Status')}
              </Button>
              <Button size='small' loading={busy} onClick={() => void runOnboarding('detect')}>
                {tr('检测本机工具', 'Detect Tools')}
              </Button>
              <Button size='small' loading={busy} onClick={() => void runOnboarding('install')}>
                {tr('安装选中工具', 'Install Selected')}
              </Button>
              <Button size='small' loading={busy} onClick={() => void runOnboarding('dismiss')}>
                {tr('跳过引导', 'Dismiss')}
              </Button>
            </div>
            {onboarding && (
              <div className={styles.stack} data-testid='ops-onboarding-result'>
                <div className={styles.hint}>
                  pending: {String(onboarding.firstRunPending)} · dismissed: {String(onboarding.dismissed)}
                </div>
                {onboarding.tools.map((tool) => (
                  <div key={tool.tool} className={styles.row}>
                    <Checkbox
                      checked={installTools.includes(tool.tool)}
                      onChange={(checked) =>
                        setInstallTools((prev) =>
                          checked ? [...prev, tool.tool] : prev.filter((x) => x !== tool.tool)
                        )
                      }
                    >
                      {tool.label} ({tool.cliName}) · {tool.installed ? tr('已安装', 'Installed') : tr('未安装', 'Missing')} ·{' '}
                      {tool.installPhase}
                    </Checkbox>
                  </div>
                ))}
              </div>
            )}
          </div>
        </Tabs.TabPane>

        <Tabs.TabPane key='access' title={tr('WebUI · 更新 · 批停', 'Access · Update · Stop')}>
          <div className={styles.stack}>
            <strong>{tr('受限协作 WebUI (Access)', 'Restricted Collaboration WebUI')}</strong>
            <div className={styles.hint}>{labels.checkAccess}</div>
            <div className={styles.row}>
              <Button size='small' loading={busy} onClick={() => void runAccess('status')}>
                {tr('查询 WebUI 状态', 'Status')}
              </Button>
              <Button type='primary' size='small' loading={busy} onClick={() => void runAccess('open')}>
                {tr('开启并签发一次码', 'Open & Issue Code')}
              </Button>
              <Button status='danger' size='small' loading={busy} onClick={() => void runAccess('close')}>
                {tr('关闭 WebUI', 'Close WebUI')}
              </Button>
            </div>
            {accessData && (
              <div className={styles.stack} data-testid='ops-access-result'>
                <div className={styles.hint}>
                  enabled: {String(accessData.enabled)} · imEnabled: {String(accessData.imEnabled)}
                  {accessData.origin ? ` · origin: ${accessData.origin}` : ''}
                </div>
                {accessData.loginCode && (
                  <div className={styles.badge} data-ready='true' data-testid='ops-access-code'>
                    {tr('一次性登录码', 'One-time code')}: {accessData.loginCode} ({accessData.expiresInSeconds ?? 120}s)
                  </div>
                )}
              </div>
            )}

            <strong>{tr('更新与热重载 (swarm-view-v1)', 'Update & Hot-Reload (swarm-view-v1)')}</strong>
            <div className={styles.row}>
              <Button size='small' loading={busy} onClick={() => void runUpdate('checkUpdate')}>
                {tr('检查更新', 'Check Update')}
              </Button>
              <Button size='small' loading={busy} onClick={() => void runUpdate('installUpdate')}>
                {tr('安装更新', 'Install Update')}
              </Button>
              <Button size='small' loading={busy} onClick={() => void runUpdate('readUiChunk')}>
                {tr('读取声明视图', 'Read UI Chunk')}
              </Button>
              <Button size='small' loading={busy} onClick={() => void runUpdate('reload')}>
                {tr('热重载', 'Reload')}
              </Button>
            </div>
            {updateData && (
              <pre
                data-testid='ops-update-view'
                style={{
                  margin: 0,
                  padding: 8,
                  borderRadius: 6,
                  background: 'var(--bg-2)',
                  fontSize: 12,
                  overflow: 'auto',
                  maxHeight: 120,
                }}
              >
                {JSON.stringify(updateData, null, 2)}
              </pre>
            )}

            <strong>{tr('两步批停控制 (StopSelection)', 'Two-Step Batch Stop')}</strong>
            <div className={styles.grid}>
              <Select
                aria-label={tr('批停范围', 'Stop scope')}
                value={stopKind}
                onChange={(v) => {
                  setStopKind(v as 'all' | 'project' | 'session');
                  setStopPreview(null);
                }}
                options={[
                  { value: 'all', label: tr('全部活跃运行 (all)', 'All active runs') },
                  { value: 'project', label: tr('按项目 (project)', 'By project') },
                  { value: 'session', label: tr('按会话 (session)', 'By session') },
                ]}
              />
              {stopKind !== 'all' && (
                <Input
                  aria-label={tr('目标 ID', 'Target ref')}
                  placeholder={tr('输入 projectId 或 sessionId', 'Enter projectId or sessionId')}
                  value={stopRef}
                  onChange={(v) => {
                    setStopRef(v);
                    setStopPreview(null);
                  }}
                />
              )}
            </div>
            <div className={styles.row}>
              <Button size='small' loading={busy} onClick={() => void previewBatchStop()}>
                {tr('第 1 步：预览停止清单', 'Step 1: Preview Selection')}
              </Button>
              {stopPreview?.selectionDigest && !stopPreview.confirmed && (
                <Button type='primary' status='danger' size='small' loading={busy} onClick={() => void confirmBatchStop()}>
                  {tr('第 2 步：确认批停', 'Step 2: Confirm Stop')}
                </Button>
              )}
            </div>
            {stopPreview && (
              <div className={styles.hint} data-testid='ops-stop-preview'>
                digest {stopPreview.selectionDigest.slice(0, 12)} · active {stopPreview.activeCount ?? 0} · nodes{' '}
                {stopPreview.nodeCount ?? 0} · confirmed {String(stopPreview.confirmed)}
              </div>
            )}
          </div>
        </Tabs.TabPane>
      </Tabs>
    </div>
  );
}
