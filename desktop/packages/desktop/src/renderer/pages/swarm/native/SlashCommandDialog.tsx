import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Button, Input, Message, Modal, Tag, Typography } from '@arco-design/web-react';
import { Check, Copy, Link, Refresh, Terminal } from '@icon-park/react';
import { useTranslation } from 'react-i18next';
import { openExternalUrl } from '@/renderer/utils/platform';
import { ToolMark } from '../Avatar';
import css from './Terminal.module.css';
import {
  TOOLS,
  type Agent,
  type AgentAuthStatus,
  type PiProviderAuthItem,
  type SlashCommandDescriptor,
} from '../types';

export type LocalAgentId = Exclude<Agent, 'acp'>;

export type SlashDialogState =
  | { kind: 'rename'; initialTitle: string }
  | { kind: 'info'; title: string; content: string; loading?: boolean; error?: string }
  | { kind: 'skill'; cmd: SlashCommandDescriptor; initialArg?: string };

export function AgentAuthModal({
  visible,
  agent,
  mode = 'login',
  initialProvider = '',
  onClose,
  onAuthChanged,
  inline = false,
  onPiLogin,
}: {
  visible: boolean;
  agent: LocalAgentId;
  mode?: 'login' | 'logout';
  initialProvider?: string;
  onClose: () => void;
  onAuthChanged?: () => void;
  inline?: boolean;
  onPiLogin?: () => void;
}) {
  const zh = !useTranslation().i18n.language || useTranslation().i18n.language.startsWith('zh');
  const tr = (cn: string, en: string) => (zh ? cn : en);
  const label = TOOLS[agent] || agent;

  const [messageApi, messageContext] = Message.useMessage();
  const [status, setStatus] = useState<AgentAuthStatus | null>(null);
  const [loading, setLoading] = useState(false);
  const [busyKey, setBusyKey] = useState('');
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');
  const [search, setSearch] = useState(initialProvider);
  const [selectedProvider, setSelectedProvider] = useState(initialProvider);
  const [apiKey, setApiKey] = useState('');
  const [loginUrl, setLoginUrl] = useState('');
  const [deviceCode, setDeviceCode] = useState('');
  const [loginRunning, setLoginRunning] = useState(false);
  const loadSeqRef = useRef(0);
  const browserLoginId = useRef<string | undefined>(undefined);
  const selectProvider = useCallback((provider: string) => {
    setApiKey('');
    setSelectedProvider(provider);
  }, []);
  const cancelLogin = useCallback(() => {
    const loginId = browserLoginId.current;
    browserLoginId.current = undefined;
    if (!loginId || !window.swarm?.agentAuth) return;
    void window.swarm.agentAuth(agent, { action: 'cancelBrowserLogin', loginId }).then(
      (result) => {
        if (result.ok === false) Message.error(result.error);
      },
      () => Message.error('无法取消登录流程')
    );
  }, [agent]);

  const loadStatus = useCallback(async () => {
    if (!window.swarm?.agentAuth) {
      setError(tr('当前环境不支持应用内认证管理', 'In-app authentication is unavailable in this environment'));
      return;
    }
    const seq = ++loadSeqRef.current;
    setLoading(true);
    setError('');
    try {
      const res = await window.swarm.agentAuth(agent, { action: 'status' });
      if (loadSeqRef.current !== seq) return;
      if (res.ok === false) {
        setError(res.error);
      } else {
        setStatus(res.status);
        if (agent === 'pi' && !selectedProvider && res.status.providers?.length) {
          const firstApi = res.status.providers.find((p) => p.authType === 'api_key') ?? res.status.providers[0];
          if (firstApi) selectProvider(firstApi.id);
        }
      }
    } catch (e) {
      if (loadSeqRef.current !== seq) return;
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      if (loadSeqRef.current === seq) setLoading(false);
    }
  }, [agent, selectedProvider, selectProvider, zh]);

  useEffect(() => {
    if (!visible) return;
    setNotice('');
    setError('');
    setApiKey('');
    setLoginUrl('');
    setDeviceCode('');
    setLoginRunning(false);
    setSearch(initialProvider);
    selectProvider(initialProvider);
    void loadStatus();
  }, [visible, agent, initialProvider]);

  useEffect(
    () => () => {
      loadSeqRef.current += 1;
      cancelLogin();
    },
    [cancelLogin]
  );

  const handleClose = () => {
    cancelLogin();
    onClose();
  };

  const providers = useMemo<PiProviderAuthItem[]>(() => {
    const list = status?.providers ?? [];
    const kw = search.trim().toLowerCase();
    const filtered = mode === 'logout' ? list.filter((p) => p.configured) : list;
    if (!kw) return filtered;
    return filtered.filter((p) => p.id.toLowerCase().includes(kw) || p.name.toLowerCase().includes(kw));
  }, [mode, search, status?.providers]);

  const activeProviderObj = useMemo(
    () => (status?.providers ?? []).find((p) => p.id === selectedProvider.trim().toLowerCase()),
    [selectedProvider, status?.providers]
  );

  const handleSaveApiKey = async () => {
    if (!window.swarm?.agentAuth) return;
    const key = apiKey.trim();
    if (!key) {
      setError(tr('请输入 API Key', 'Enter an API key'));
      return;
    }
    if (activeProviderObj?.authType === 'oauth') {
      setError(tr('请使用此服务商的 OAuth 登录方式', 'Sign in with OAuth for this provider.'));
      return;
    }
    if (agent === 'pi' && !selectedProvider.trim()) {
      setError(tr('请选择或输入 Provider ID', 'Select or enter a provider ID'));
      return;
    }
    setBusyKey('save');
    setError('');
    setNotice('');
    try {
      const res = await window.swarm.agentAuth(agent, {
        action: 'saveApiKey',
        ...(agent === 'pi' ? { provider: selectedProvider.trim().toLowerCase() } : {}),
        apiKey: key,
      });
      if (res.ok === false) {
        setError(res.error);
      } else {
        setStatus(res.status);
        setApiKey('');
        setNotice(res.message || tr('凭据已保存', 'Credentials saved'));
        onAuthChanged?.();
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusyKey('');
    }
  };

  const handleLogout = async (providerId?: string) => {
    if (!window.swarm?.agentAuth) return;
    setBusyKey(`logout:${providerId ?? 'all'}`);
    setError('');
    setNotice('');
    try {
      const res = await window.swarm.agentAuth(agent, {
        action: 'logout',
        ...(providerId ? { provider: providerId } : {}),
      });
      if (res.ok === false) {
        setError(res.error);
      } else {
        setStatus(res.status);
        setNotice(res.message || tr('已退出登录', 'Signed out'));
        onAuthChanged?.();
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusyKey('');
    }
  };

  const handleStartBrowserLogin = async () => {
    if (!window.swarm?.agentAuth) return;
    if (browserLoginId.current) return;
    const loginId = crypto.randomUUID();
    browserLoginId.current = loginId;
    setBusyKey('browser');
    setError('');
    setNotice('');
    setLoginUrl('');
    setDeviceCode('');
    try {
      const res = await window.swarm.agentAuth(agent, { action: 'startBrowserLogin', loginId });
      if (browserLoginId.current !== loginId) return;
      if (res.ok === false || !res.loginRunning) browserLoginId.current = undefined;
      if (res.ok === false) {
        setError(res.error);
      } else {
        setStatus(res.status);
        setLoginUrl(res.loginUrl ?? '');
        setDeviceCode(res.deviceCode ?? '');
        setLoginRunning(Boolean(res.loginRunning));
        setNotice(res.message || tr('已发起浏览器登录', 'Browser sign-in started'));
        if (res.status.authenticated) onAuthChanged?.();
      }
    } catch (e) {
      if (browserLoginId.current !== loginId) return;
      browserLoginId.current = undefined;
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      if (!browserLoginId.current || browserLoginId.current === loginId) setBusyKey('');
    }
  };

  const title = (
    <div className='flex items-center gap-8px'>
      <ToolMark id={agent} size={20} />
      <span>
        {label} · {mode === 'logout' ? tr('退出登录与凭据管理', 'Sign out & credentials') : tr('账号与认证配置', 'Sign in & provider auth')}
      </span>
    </div>
  );
  const footer = (
    <div className='flex items-center justify-between gap-8px'>
      <Button size='small' icon={<Refresh size={13} />} loading={loading} onClick={() => void loadStatus()}>
        {tr('刷新状态', 'Refresh status')}
      </Button>
      <Button type='primary' size='small' onClick={handleClose}>
        {tr('完成', 'Done')}
      </Button>
    </div>
  );
  const content = (
    <div className='flex flex-col gap-12px' data-testid='agent-auth-modal'>
      {messageContext}
      <div className='flex items-center justify-between gap-10px rounded-8px border border-border-2 bg-fill-1 px-12px py-10px'>
        <div className='min-w-0 flex-1'>
          <div className='flex items-center gap-8px'>
            <strong>{label}</strong>
            {status?.version && <span className='text-12px text-t-tertiary'>{status.version}</span>}
            <Tag size='small' color={!status ? 'gray' : !status.installed ? 'red' : status.authenticated ? 'green' : 'gold'}>
              {!status
                ? tr('检测中', 'Checking')
                : !status.installed
                  ? tr('未安装', 'Missing')
                  : status.authenticated
                    ? tr('已连接', 'Connected')
                    : tr('需登录', 'Needs sign-in')}
            </Tag>
          </div>
          {status?.authDetail && (
            <div className='mt-4px break-words text-12px text-t-secondary'>{status.authDetail}</div>
          )}
        </div>
        {status?.authenticated && agent !== 'pi' && (
          <Button
            size='small'
            status='danger'
            loading={busyKey === 'logout:all'}
            onClick={() => void handleLogout()}
          >
            {tr('退出登录', 'Sign out')}
          </Button>
        )}
      </div>

      {error && (
        <div role='alert' className='rounded-6px bg-danger-1 px-10px py-8px text-12px text-danger-6'>
          {error}
        </div>
      )}
      {notice && (
        <div role='status' className='rounded-6px bg-success-1 px-10px py-8px text-12px text-success-6'>
          {notice}
        </div>
      )}

      {agent === 'pi' && status?.installed && (
        <>
          <Input
            size='small'
            allowClear
            value={search}
            onChange={setSearch}
            placeholder={tr('筛选 Provider（如 anthropic、openai、openrouter…）', 'Filter providers...')}
            aria-label={tr('筛选 Provider', 'Filter providers')}
          />
          <div className='flex max-h-220px flex-col gap-6px overflow-y-auto rounded-8px border border-border-2 p-8px'>
            {providers.length === 0 ? (
              <Typography.Text type='secondary' className='py-12px text-center text-12px'>
                {mode === 'logout'
                  ? tr('暂无已保存的 Provider 凭据', 'No stored provider credentials')
                  : tr('没有匹配的 Provider，可在下方直接输入自定义 Provider ID', 'No matching providers; enter a custom ID below')}
              </Typography.Text>
            ) : (
              providers.map((item) => {
                const picked = selectedProvider.trim().toLowerCase() === item.id;
                return (
                  <div
                    key={item.id}
                    data-testid={`pi-provider-${item.id}`}
                    className={`flex cursor-pointer items-center justify-between gap-8px rounded-6px border px-10px py-6px ${
                      picked ? 'border-primary-6 bg-fill-2' : 'border-transparent hover:bg-fill-1'
                    }`}
                    onClick={() => selectProvider(item.id)}
                  >
                    <div className='min-w-0 flex-1'>
                      <div className='flex items-center gap-6px'>
                        <span className='truncate text-13px font-medium'>{item.name}</span>
                        <Tag size='small' color={item.authType === 'oauth' ? 'arcoblue' : 'gray'}>
                          {item.authType === 'oauth' ? 'OAuth' : 'API Key'}
                        </Tag>
                      </div>
                      <div className='text-11px text-t-tertiary'>{item.id}</div>
                    </div>
                    <div className='flex items-center gap-6px' onClick={(e) => e.stopPropagation()}>
                      {item.configured ? (
                        <>
                          <Tag size='small' color='green' icon={<Check size={11} />}>
                            {item.source || tr('已配置', 'Configured')}
                          </Tag>
                          <Button
                            size='mini'
                            status='danger'
                            type='text'
                            loading={busyKey === `logout:${item.id}`}
                            onClick={() => void handleLogout(item.id)}
                          >
                            {tr('移除', 'Remove')}
                          </Button>
                        </>
                      ) : (
                        <Tag size='small' color='gray'>
                          {tr('未配置', 'Not configured')}
                        </Tag>
                      )}
                    </div>
                  </div>
                );
              })
            )}
          </div>

          {mode !== 'logout' && (
            <div className='flex flex-col gap-8px rounded-8px border border-border-2 p-10px'>
              <div className='text-12px font-medium text-t-primary'>
                {tr('配置 API Key（直接写入本机 ~/.pi/agent/auth.json，0600 权限）', 'Configure API Key (writes ~/.pi/agent/auth.json with 0600 mode)')}
              </div>
              <div className='flex gap-8px'>
                <Input
                  size='small'
                  style={{ width: 170 }}
                  value={selectedProvider}
                  onChange={selectProvider}
                  placeholder='provider id'
                  aria-label={tr('Provider ID', 'Provider ID')}
                />
                <Input.Password
                  size='small'
                  value={apiKey}
                  onChange={setApiKey}
                  disabled={activeProviderObj?.authType === 'oauth'}
                  placeholder={tr('输入对应 Provider 的 API Key', 'Enter API key')}
                  aria-label={tr('API Key', 'API Key')}
                  onPressEnter={() => void handleSaveApiKey()}
                />
                <Button
                  type='primary'
                  size='small'
                  disabled={activeProviderObj?.authType === 'oauth'}
                  loading={busyKey === 'save'}
                  onClick={() => void handleSaveApiKey()}
                >
                  {tr('保存', 'Save')}
                </Button>
              </div>
              {activeProviderObj?.authType === 'oauth' && (
                <div className='flex items-center justify-between gap-8px text-12px text-t-secondary'>
                  <span>
                    {tr(
                      `${activeProviderObj.name} 属于交互式 OAuth 订阅登录，完成后点击「刷新状态」即可生效。`,
                      `${activeProviderObj.name} uses interactive OAuth sign-in. Refresh status after signing in.`
                    )}
                  </span>
                  {onPiLogin && (
                    <Button
                      size='mini'
                      type='outline'
                      icon={<Terminal size={12} />}
                      onClick={onPiLogin}
                    >
                      {tr('进入 Pi 登录菜单', 'Open Pi sign-in menu')}
                    </Button>
                  )}
                </div>
              )}
            </div>
          )}
        </>
      )}

      {agent !== 'pi' && status?.installed && (
        <div className='flex flex-col gap-10px rounded-8px border border-border-2 p-12px'>
          {status.loginHint && <div className='text-12px text-t-secondary'>{status.loginHint}</div>}
          <div className='flex flex-wrap items-center gap-8px'>
            {status.supportsBrowserLogin && mode !== 'logout' && (
              <Button
                type='primary'
                size='small'
                loading={busyKey === 'browser'}
                disabled={loginRunning}
                onClick={() => void handleStartBrowserLogin()}
              >
                {tr('浏览器一键登录', 'Sign in via browser')}
              </Button>
            )}
            {loginRunning && (
              <Button
                size='small'
                onClick={() => {
                  cancelLogin();
                  setLoginUrl('');
                  setDeviceCode('');
                  setNotice('');
                  setLoginRunning(false);
                }}
              >
                {tr('取消登录', 'Cancel sign-in')}
              </Button>
            )}
          </div>

          {loginUrl && (
            <div className='flex flex-wrap items-center gap-8px rounded-6px bg-fill-1 px-10px py-8px text-12px'>
              <Button
                size='mini'
                type='primary'
                icon={<Link size={12} />}
                onClick={() => void openExternalUrl(loginUrl)}
              >
                {tr('在浏览器打开授权链接', 'Open authorization link')}
              </Button>
              {deviceCode && (
                <Button
                  size='mini'
                  type='outline'
                  icon={<Copy size={12} />}
                  onClick={async () => {
                    try {
                      await navigator.clipboard.writeText(deviceCode);
                      messageApi.success?.(tr('已复制验证码', 'Code copied'));
                    } catch {
                      messageApi.error?.(tr('复制失败，请手动复制', 'Copy failed'));
                    }
                  }}
                >
                  {tr('验证码', 'Code')}: {deviceCode}
                </Button>
              )}
            </div>
          )}

          {status.supportsApiKey && mode !== 'logout' && (
            <div className='flex gap-8px pt-4px'>
              <Input.Password
                size='small'
                value={apiKey}
                onChange={setApiKey}
                placeholder={tr('或直接输入 API Key（通过标准输入安全传递）', 'Or enter API key (piped securely via stdin)')}
                aria-label={tr('API Key', 'API Key')}
                onPressEnter={() => void handleSaveApiKey()}
              />
              <Button type='outline' size='small' loading={busyKey === 'save'} onClick={() => void handleSaveApiKey()}>
                {tr('保存 Key', 'Save key')}
              </Button>
            </div>
          )}
        </div>
      )}
    </div>
  );
  if (inline) {
    return (
      <section className={css.account} aria-label={label + ' /' + mode}>
        {title}
        <div className={css.accountBody}>{content}</div>
        {footer}
      </section>
    );
  }
  return (
    <Modal
      visible={visible}
      focusLock
      onCancel={handleClose}
      style={{ width: 540, maxWidth: 'calc(100vw - 32px)' }}
      title={title}
      footer={footer}
    >
      {content}
    </Modal>
  );
}

export function SlashCommandDialog({
  state,
  onClose,
  onRename,
  onSubmitSkill,
  onInsertDraft,
}: {
  state: SlashDialogState | null;
  onClose: () => void;
  onRename: (title: string) => Promise<void>;
  onSubmitSkill: (text: string) => Promise<void>;
  onInsertDraft: (text: string) => void;
}) {
  const zh = !useTranslation().i18n.language || useTranslation().i18n.language.startsWith('zh');
  const tr = (cn: string, en: string) => (zh ? cn : en);
  const [messageApi, messageContext] = Message.useMessage();
  const [titleVal, setTitleVal] = useState('');
  const [argVal, setArgVal] = useState('');
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (state?.kind === 'rename') setTitleVal(state.initialTitle);
    else if (state?.kind === 'skill') setArgVal(state.initialArg ?? '');
  }, [state]);

  if (!state) return null;

  if (state.kind === 'rename') {
    return (
      <Modal
        visible
        focusLock
        title={tr('重命名会话 (/name)', 'Rename session (/name)')}
        onCancel={onClose}
        confirmLoading={submitting}
        okButtonProps={{ disabled: !titleVal.trim() }}
        onOk={async () => {
          if (!titleVal.trim()) return;
          setSubmitting(true);
          try {
            await onRename(titleVal.trim());
            onClose();
          } finally {
            setSubmitting(false);
          }
        }}
        style={{ width: 420, maxWidth: 'calc(100vw - 32px)' }}
      >
        <Input
          autoFocus
          value={titleVal}
          onChange={setTitleVal}
          placeholder={tr('输入新的会话名称', 'Enter new session title')}
          aria-label={tr('新的会话名称', 'New session title')}
          onPressEnter={async () => {
            if (!titleVal.trim() || submitting) return;
            setSubmitting(true);
            try {
              await onRename(titleVal.trim());
              onClose();
            } finally {
              setSubmitting(false);
            }
          }}
        />
      </Modal>
    );
  }

  if (state.kind === 'info') {
    return (
      <Modal
        visible
        focusLock
        title={state.title}
        onCancel={onClose}
        style={{ width: 520, maxWidth: 'calc(100vw - 32px)' }}
        footer={
          <div className='flex justify-end gap-8px'>
            {state.content && (
              <Button
                size='small'
                icon={<Copy size={13} />}
                onClick={async () => {
                  try {
                    await navigator.clipboard.writeText(state.content);
                    messageApi.success?.(tr('已复制内容', 'Copied'));
                  } catch {
                    messageApi.error?.(tr('复制失败，请手动复制', 'Copy failed'));
                  }
                }}
              >
                {tr('复制', 'Copy')}
              </Button>
            )}
            <Button type='primary' size='small' onClick={onClose}>
              {tr('关闭', 'Close')}
            </Button>
          </div>
        }
      >
        <div data-testid='slash-info-modal'>
          {messageContext}
          {state.loading ? (
            <Typography.Text type='secondary'>{tr('正在查询真实状态…', 'Fetching live status…')}</Typography.Text>
          ) : state.error ? (
            <div role='alert' className='rounded-6px bg-danger-1 px-10px py-8px text-12px text-danger-6'>
              {state.error}
            </div>
          ) : (
            <pre className='m-0 max-h-340px overflow-auto whitespace-pre-wrap break-words rounded-8px bg-fill-1 p-12px text-12px'>
              {state.content}
            </pre>
          )}
        </div>
      </Modal>
    );
  }

  if (state.kind === 'skill') {
    const commandText = `/${state.cmd.name}${argVal.trim() ? ` ${argVal.trim()}` : ''}`;
    return (
      <Modal
        visible
        focusLock
        title={
          <div className='flex items-center gap-8px'>
            <span>/{state.cmd.name}</span>
            <Tag size='small' color='arcoblue'>
              {state.cmd.source === 'skill' ? 'Skill' : tr('扩展命令', 'Extension')}
            </Tag>
          </div>
        }
        onCancel={onClose}
        style={{ width: 480, maxWidth: 'calc(100vw - 32px)' }}
        footer={
          <div className='flex justify-end gap-8px'>
            <Button
              size='small'
              onClick={() => {
                onInsertDraft(`${commandText} `);
                onClose();
              }}
            >
              {tr('填入输入框', 'Insert to input')}
            </Button>
            <Button
              type='primary'
              size='small'
              loading={submitting}
              onClick={async () => {
                setSubmitting(true);
                try {
                  await onSubmitSkill(commandText);
                  onClose();
                } finally {
                  setSubmitting(false);
                }
              }}
            >
              {tr('直接发送', 'Send now')}
            </Button>
          </div>
        }
      >
        <div className='flex flex-col gap-10px' data-testid='slash-skill-modal'>
          <div className='text-12px text-t-secondary'>{state.cmd.description}</div>
          <Input.TextArea
            autoFocus
            autoSize={{ minRows: 2, maxRows: 5 }}
            value={argVal}
            onChange={setArgVal}
            placeholder={state.cmd.hint || tr('可选：输入补充说明或参数…', 'Optional arguments or prompt…')}
          />
        </div>
      </Modal>
    );
  }
  return null;
}
