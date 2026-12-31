import React from 'react';
import { Button, Checkbox, Input, Select } from '@arco-design/web-react';
import { AddUser } from '@icon-park/react';
import { BotAvatar } from '../Avatar';
import type { Bot, Group, Project } from '../types';
import { useLabels } from './labels';
import styles from './Manage.module.css';

type GroupDraft = Omit<Group, 'id'>;
type Props = {
  group: GroupDraft;
  bots: Bot[];
  available: Bot[];
  projects: Project[];
  isEditing?: boolean;
  onChooseWorkspace: () => void;
  change: (value: GroupDraft) => void;
  manage: () => void;
  membershipValid: boolean;
  inviting: boolean;
  setInviting: (open: boolean) => void;
};

/** Allow naming a group before inviting any bots. */
export function GroupFields({
  group,
  bots,
  available,
  projects,
  isEditing,
  onChooseWorkspace,
  change,
  manage,
  membershipValid,
  inviting,
  setInviting,
}: Props) {
  const t = useLabels();
  const { memberIds } = group;
  const missing = memberIds.filter((id) => !bots.some((bot) => bot.id === id));
  const ready = memberIds.length > 0 && membershipValid;
  function toggle(id: string, checked: boolean) {
    change({ ...group, memberIds: checked ? [...memberIds, id] : memberIds.filter((member) => member !== id) });
  }
  return (
    <div className={styles.stack}>
      <div>
        {t.groupName}
        <Input aria-label={t.groupName} autoFocus value={group.name} onChange={(name) => change({ ...group, name })} />
      </div>
      <div>
        工作区目录
        <div className={styles.row} style={{ marginTop: 4 }}>
          <Select
            aria-label='工作区目录'
            allowClear={!isEditing}
            disabled={isEditing}
            showSearch
            style={{ flex: 1, minWidth: 0 }}
            placeholder='未绑定工作区（纯对话）'
            value={group.projectId || undefined}
            options={projects.map((p) => ({ value: p.id, label: `${p.name} · ${p.path}` }))}
            onChange={(projectId?: string) => change({ ...group, projectId: projectId || undefined })}
          />
          <Button
            type='outline'
            disabled={isEditing}
            data-testid='group-choose-workspace'
            onClick={onChooseWorkspace}
          >
            选择目录
          </Button>
        </div>
        {isEditing && (
          <div className={styles.hint} style={{ marginTop: 4 }}>
            群创建后所属项目不可变更，如需更换请新建群聊。
          </div>
        )}
      </div>
      <div className={styles.row}>
        <strong className={styles.info}>
          {t.members} · {memberIds.length}
        </strong>
        <span className={styles.badge} data-ready={ready}>
          {!membershipValid ? t.unavailable : ready ? t.ready : t.pending}
        </span>
        <Button type='text' icon={<AddUser />} aria-expanded={inviting} onClick={() => setInviting(!inviting)}>
          {t.invite}
        </Button>
      </div>
      <div className={styles.hint}>{available.length ? t.groupHelp : t.needBots}</div>
      {inviting && (
        <>
          <div className={styles.members}>
            {bots.map((b) => {
                const checked = memberIds.includes(b.id);
                return (
                  <div className={styles.row} key={b.id}>
                    <Checkbox
                      className={styles.member}
                      checked={checked}
                      disabled={!checked && !available.includes(b)}
                      onChange={(on) => toggle(b.id, on)}
                    >
                      <BotAvatar bot={b} size={32} />
                      <span className={styles.info}>
                        <strong>{b.name}</strong>
                        <span className={styles.hint}>
                          {b.id} · {b.agent} · {b.model || t.default}
                        </span>
                      </span>
                    </Checkbox>
                    {!available.includes(b) && (
                      <span className={styles.hint}>{t.disabled}</span>
                    )}
                  </div>
                );
              })}
            {missing.map((id) => (
              <div className={styles.row} key={id}>
                <Checkbox checked onChange={() => toggle(id, false)}>
                  {id} · {t.unavailable}
                </Checkbox>
              </div>
            ))}
          </div>
          <Button type='outline' onClick={manage}>
            {t.bots}
          </Button>
        </>
      )}
    </div>
  );
}
