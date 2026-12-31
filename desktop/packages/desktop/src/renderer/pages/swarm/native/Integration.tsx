import React, { createContext, useContext } from 'react';
import { Button, Tooltip } from '@arco-design/web-react';
import { Column, EveryUser, Robot, FolderOpen, Plus } from '@icon-park/react';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router-dom';
import { ToolMark } from '../Avatar';
import { TOOLS, type Project } from '../types';
import styles from './Integration.module.css';

export type ActiveTool = { agent: string; model?: string; label?: string };

export type WorkspaceView = 'files' | 'git' | 'artifacts';
type Slots = {
  openWorkspace?: (view: WorkspaceView) => void;
  quotaOpen?: boolean;
  showQuota?: (open: boolean) => void;
  activeTool?: ActiveTool;
  sidebar: React.ReactElement;
  stage: React.ReactNode;
  active: boolean;
  ready: boolean;
  installed: string[];
  projects: Project[];
  hasHistory: boolean;
  unreadCount?: number;
  runningCount?: number;
  botCount?: number;
  rescanAgents?: () => void;
  showTools: () => void;
  newTool: (projectId?: string) => void;
  openBot: (botId?: string) => void;
  renderBotsPage?: () => React.ReactNode;
  newGroup: () => void;
  groups: () => void;
  workspaces: () => void;
  startTool: (agent: string, projectId?: string) => void;
  directCollabAvailable?: boolean;
};
export { DirectCollabSlot, type DirectCollabSlotProps } from './DirectCollabSlot';
export const Collaboration = createContext<Slots | null>(null);
export type SharedFolder = { rows: React.ReactNode; archive: () => void; expanded: boolean; toggle: () => void };
export const ProjectRows = createContext(new Map<string, SharedFolder>());
export const SidebarNativeSections = createContext<React.ReactNode>(null);

export function CollaborationPage() {
  return useContext(Collaboration)?.stage ?? null;
}

export function CollaborationActions({ onOpen }: { onOpen?: () => void }) {
  const hub = useContext(Collaboration);
  const zh = useTranslation().i18n.language?.startsWith('zh');
  if (!hub) return null;
  return (
    <div className={styles.actions}>
      <Button type='text' icon={<Robot />} onClick={() => hub.openBot()}>
        {zh ? 'Bot 管理' : 'Bots'}
      </Button>
      <Button type='text' icon={<EveryUser />} onClick={hub.groups}>
        {zh ? '群聊' : 'Groups'}
      </Button>
      <Tooltip content={zh ? '新建群聊' : 'New group'}>
        <Button aria-label={zh ? '新建群聊' : 'New group'} type='text' icon={<Plus />} onClick={hub.newGroup} />
      </Tooltip>
      <Button
        type='text'
        icon={<Column />}
        aria-pressed={hub.active}
        onClick={() => {
          hub.showTools();
          onOpen?.();
        }}
      >
        {zh ? '工具会话' : 'Tool tabs'}
      </Button>
      <Tooltip content={zh ? '项目管理' : 'Projects'}>
        <Button type='text' aria-label={zh ? '项目管理' : 'Projects'} icon={<FolderOpen />} onClick={hub.workspaces} />
      </Tooltip>
    </div>
  );
}

export function QuickTools({ workspace }: { workspace?: string }) {
  const hub = useContext(Collaboration);
  const zh = useTranslation().i18n.language?.startsWith('zh');
  if (!hub?.ready) return null;
  const match = hub.projects.find((p) => p.path === workspace);
  // A native workspace selection is not a grant to the collaboration service.
  if (workspace && !match) return null;
  return (
    <div className={styles.quick}>
      <span>{zh ? '工具分栏' : 'Tool tabs'}</span>
      {Object.entries(TOOLS)
        .filter(([agent]) => hub.installed.includes(agent))
        .map(([agent, label]) => (
          <Button
            key={agent}
            type='text'
            icon={<ToolMark id={agent} size={15} />}
            onClick={() => hub.startTool(agent, match?.id)}
          >
            {label}
          </Button>
        ))}
      <Button type='text' onClick={() => hub.newTool(match?.id)}>
        {zh ? '更多工具' : 'More tools'}
      </Button>
    </div>
  );
}

export function ProjectShortcuts({ folder }: { folder: string }) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const shared = useContext(ProjectRows).get(folder);
  if (!shared) return null;
  return (
    <div className={styles.common}>
      {shared.rows}
      <div className={styles.projectTools}>
        <Button
          type='text'
          size='mini'
          icon={<Plus />}
          onClick={() => void navigate('/guid', { state: { workspace: folder } })}
        >
          {t('conversation.welcome.newConversation')}
        </Button>
        <Button type='text' size='mini' onClick={shared.archive}>
          {t('conversation.history.archiveProject')}
        </Button>
      </div>
    </div>
  );
}
