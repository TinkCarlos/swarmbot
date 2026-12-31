import React, { useCallback, useEffect, useState } from 'react';
import { Button } from '@arco-design/web-react';
import { useTranslation } from 'react-i18next';
import { AgentAuthModal, type LocalAgentId } from './SlashCommandDialog';
import { InlinePiDialog } from './Terminal';
import {
  isPiDialogName,
  type Agent,
  type AgentInfoCommand,
  type PiDialogName,
  type SlashCommandCatalog,
  type SlashCommandDescriptor,
  TOOLS,
} from '../types';
import css from './Terminal.module.css';

type Panel =
  | { kind: 'pi'; name: PiDialogName }
  | { kind: 'auth'; agent: LocalAgentId; name: 'login' | 'logout'; provider: string }
  | { kind: 'info'; agent: LocalAgentId; name: AgentInfoCommand; content?: string; error?: string };

export function useToolCommandPanel(
  agent: Agent,
  scope: string,
  catalog: SlashCommandCatalog | null,
  error: (message: string) => void,
  onReturn: (focus: boolean) => void
) {
  const zh = useTranslation().i18n.language?.startsWith('zh');
  const [panel, setPanel] = useState<Panel>();
  useEffect(() => {
    setPanel(undefined);
  }, [agent, scope]);

  const open = useCallback(
    (cmd: SlashCommandDescriptor, arg: string) => {
      const { name } = cmd;
      if (cmd.kind !== 'execute' || cmd.source !== 'native' || agent === 'acp') return false;
      if (!catalog?.supported || catalog.agent !== agent || !catalog.commands.includes(cmd)) {
        error(zh ? '工具已切换，请重新选择命令。' : 'The tool changed. Select the command again.');
        return true;
      }
      setPanel(undefined);
      if (agent === 'pi' && isPiDialogName(name) && !(name === 'login' && arg)) {
        if (arg || !window.swarm?.nativeOpen) {
          error(
            arg
              ? zh
                ? '此交互命令不接受参数。'
                : 'This command takes no arguments.'
              : zh
                ? '当前窗口不支持工具交互。'
                : 'Interactive commands are unavailable in this window.'
          );
          return true;
        }
        setPanel({ kind: 'pi', name });
        return true;
      }
      if (name === 'login' || name === 'logout') {
        if (arg && (agent !== 'pi' || name !== 'login' || !/^[a-z0-9][a-z0-9._-]{0,63}$/.test(arg))) {
          error(zh ? '请使用有效的服务商 ID。' : 'Provide a valid provider ID.');
          return true;
        }
        setPanel({ kind: 'auth', agent, name, provider: arg });
        return true;
      }
      if (name !== 'usage' && name !== 'status' && name !== 'changelog') return false;
      const pending: Panel = { kind: 'info', agent, name };
      setPanel(pending);
      const finish = (result: Panel) => setPanel((current) => (current === pending ? result : current));
      const query = window.swarm?.agentInfo;
      if (!query) finish({ ...pending, error: zh ? '当前窗口不支持此查询。' : 'Query unavailable.' });
      else
        void query(agent, name).then(
          (res) => finish(res.ok === true ? { ...pending, content: res.content } : { ...pending, error: res.error }),
          (exc: unknown) => finish({ ...pending, error: String(exc) })
        );
      return true;
    },
    [agent, catalog, error, zh]
  );

  const close = (focus = true) => {
    setPanel(undefined);
    onReturn(focus);
  };
  const view = !panel ? null : panel.kind === 'pi' ? (
    <InlinePiDialog key={panel.name} id={scope} name={panel.name} onReturn={close} />
  ) : panel.kind === 'auth' ? (
    <AgentAuthModal
      key={panel.agent + ':' + panel.name + ':' + panel.provider}
      visible
      inline
      agent={panel.agent}
      mode={panel.name}
      initialProvider={panel.provider}
      onClose={close}
      onPiLogin={panel.agent === 'pi' ? () => setPanel({ kind: 'pi', name: 'login' }) : undefined}
    />
  ) : (
    <section className={css.dialog}>
      <div className={css.dialogHead}>
        <strong>{TOOLS[panel.agent]}</strong>
        <code>/{panel.name}</code>
        <Button type='text' size='mini' onClick={() => close()}>
          {zh ? '返回对话' : 'Back to chat'}
        </Button>
      </div>
      <pre className={css.report} role={panel.error ? 'alert' : 'status'}>
        {panel.error ?? panel.content ?? (zh ? '正在查询…' : 'Loading…')}
      </pre>
    </section>
  );
  return { open, view, clear: () => setPanel(undefined) };
}
