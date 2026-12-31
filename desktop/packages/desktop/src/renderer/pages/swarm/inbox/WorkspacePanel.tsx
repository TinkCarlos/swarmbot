import { completeHistory } from '../GroupHistory/useGroupHistory';
import React, { useState } from 'react';
import { Button, Drawer } from '@arco-design/web-react';
import { Left } from '@icon-park/react';
import { useTranslation } from 'react-i18next';
import type { WorkspaceView } from '../native/Integration';
import { FilesTab } from '../review/FilesTab';
import { FilePreviewPane } from '../review/FilePreviewPane';
import { ChangesTab } from '../review/ChangesTab';
import { LineDiffPane, type DiffTarget } from '../review/LineDiffPane';
import type { GroupBinding, Project, ReviewFileEntry, Session, State, TurnSummary } from '../types';
import { useWords } from '../words';
import css from '../review/ReviewDrawer.module.css';

type Props = {
  view: WorkspaceView;
  session?: Session;
  project?: Project;
  data: State;
  onClose: () => void;
  onProjects: () => void;
};

type Preview = { file: ReviewFileEntry; binding?: GroupBinding } | { diff: DiffTarget };

/** Read-only workspace drawer. The daemon resolves IDs to already granted folders. */
export function WorkspacePanel({ view, session, project, data, onClose, onProjects }: Props) {
  const words = useWords();
  const { t } = useTranslation();
  const [preview, setPreview] = useState<Preview>();
  const [turnId, setTurnId] = useState<string>();
  const groupId = session?.kind === 'group' ? session.targetId : undefined;
  const group = data.groups.find((g) => g.id === groupId);
  const scope =
    groupId ??
    (project
      ? 'project:' + project.id
      : session?.workspace && !session.projectId
        ? 'session:' + session.id
        : undefined);
  const [artifactHistory, setArtifactHistory] = useState<{ id: string; items?: Session['messages']; error?: string }>();
  const paged = view === 'artifacts' && session?.pagedHistory ? session : undefined;
  const id = paged?.id;
  const rev = group?.activeTurnId;
  React.useEffect(() => {
    if (!id || !paged) return;
    let current = true;
    void completeHistory(paged, () => current)
      .then((items) => { if (current) setArtifactHistory({ id, items }); })
      .catch((e) => { if (current) setArtifactHistory({ id, error: String(e) }); });
    return () => { current = false; };
  }, [id, rev]);
  const history = artifactHistory?.id === id ? artifactHistory : undefined;
  const turns: TurnSummary[] = [];
  if (view === 'artifacts' && session && session.kind !== 'solo') {
    const seen = new Set<string>();
    for (const m of (history?.items ?? session.messages).toReversed()) {
      if (!m.turnId || seen.has(m.turnId)) continue;
      seen.add(m.turnId);
      turns.push({ id: m.turnId, groupId: groupId ?? '', status: turns.length === 0 ? session.status : '' });
    }
  }
  const selected = turnId ?? turns[0]?.id;
  const title = view === 'git' ? 'Git' : view === 'files' ? words.reviewFiles : words.artifacts;
  const hasRoot = groupId ? Boolean(group?.binding || group?.projectId || session?.workspace) : Boolean(scope);
  return (
    <Drawer
      visible
      focusLock
      width={preview ? 'min(880px, 96vw)' : 'min(480px, 96vw)'}
      title={
        <div className={css.toolbar}>
          {preview && (
            <Button
              size='small'
              type='text'
              icon={<Left />}
              aria-label={t('common.goBack')}
              onClick={() => setPreview(undefined)}
            />
          )}
          {title}
          {project && <small className={css.ellipsis}>{project.name}</small>}
        </div>
      }
      bodyStyle={{ display: 'flex', flexDirection: 'column', padding: 0, overflow: 'hidden' }}
      footer={null}
      onCancel={onClose}
    >
      {preview && 'diff' in preview ? (
        <LineDiffPane target={preview.diff} viewEpoch={1} />
      ) : preview && 'file' in preview && scope ? (
        <FilePreviewPane
          groupId={scope}
          binding={preview.binding}
          path={preview.file.relativePath}
          version={preview.file.version}
          viewEpoch={1}
        />
      ) : paged && !history?.items ? (
        <div className={css.empty}>{history?.error ?? t('common.loading')}</div>
      ) : view === 'artifacts' && !selected ? (
        <div className={css.empty}>{words.noArtifacts}</div>
      ) : view !== 'artifacts' && (!scope || !hasRoot) ? (
        <div className={css.empty}>
          <p>{words.workspaceMissing}</p>
          <Button size='small' onClick={onProjects}>
            {words.projects}
          </Button>
        </div>
      ) : view === 'files' && scope ? (
        <FilesTab
          groupId={scope}
          binding={group?.binding}
          hasWorkspace
          viewEpoch={1}
          onOpenSettings={onProjects}
          onOpenPreview={(file, binding) => setPreview({ file, binding })}
        />
      ) : (
        <ChangesTab
          key={selected}
          readOnlyView={view === 'git' ? 'git' : 'turn'}
          groupId={view === 'git' ? scope : groupId}
          directTurnId={view === 'artifacts' && session?.kind === 'bot' ? selected : undefined}
          binding={group?.binding}
          bots={data.bots}
          turns={turns}
          selectedTurnId={selected}
          onSelectTurn={setTurnId}
          viewEpoch={1}
          onOpenDiff={(diff) => setPreview({ diff })}
        />
      )}
    </Drawer>
  );
}
