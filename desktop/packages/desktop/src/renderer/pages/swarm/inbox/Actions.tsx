import React, { useState } from 'react';
import { Button, Dropdown, Menu } from '@arco-design/web-react';

import { useInboxWords } from './useInboxWords';
import type { View } from './inboxModel';
import { Check, Filter, Inbox, List, More, Refresh, Robot } from '@icon-park/react';
import css from './Sidebar.module.css';

const MenuLinesIcon: React.FC<{ size?: number }> = ({ size = 16 }) => (
  <svg
    width={size}
    height={size}
    viewBox='0 0 16 16'
    fill='none'
    stroke='currentColor'
    strokeWidth='1.5'
    strokeLinecap='round'
    aria-hidden='true'
    focusable='false'
  >
    <line x1='2.5' y1='4.25' x2='13.5' y2='4.25' />
    <line x1='4.5' y1='8' x2='11.5' y2='8' />
    <line x1='6.5' y1='11.75' x2='9.5' y2='11.75' />
  </svg>
);

export type Action = {
  label: string;
  icon?: React.ReactNode;
  run: () => void;
  disabled?: boolean;
  reason?: string;
  danger?: boolean;
  hint?: string;
};
type Props = {
  label: string;
  items: () => Action[];
  children?: React.ReactNode;
  icon?: React.ReactNode;
  caption?: string;
  heading?: React.ReactNode;
};

/** Share the same commands between the row context menu and its keyboard-accessible button. */
export function Actions({ label, items, children, icon, caption, heading }: Props) {
  const [open, setOpen] = useState(false);
  const entries = open ? items() : [];
  return (
    <Dropdown
      trigger='contextMenu'
      triggerProps={{ alignPoint: false }}
      position='br'
      popupVisible={open}
      onVisibleChange={setOpen}
      droplist={
        <Menu
          className={css.menu}
          onClickMenuItem={(key) => {
            const command = entries[Number(key)];
            if (command && !command.disabled && !command.reason) command.run();
          }}
        >
          {open && heading && (
            <Menu.Item key='heading' disabled className={css.heading}>
              {heading}
            </Menu.Item>
          )}
          {entries.map((item, i) => (
            <Menu.Item
              key={String(i)}
              disabled={!!item.reason || item.disabled}
              className={item.danger ? css.danger : undefined}
            >
              <span className={css.command} title={item.reason}>
                {item.icon}
                {item.label}
                {item.hint && <small>{item.hint}</small>}
              </span>
              {item.reason && <small className={css.reason}>{item.reason}</small>}
            </Menu.Item>
          ))}
        </Menu>
      }
    >
      <div
        className={children ? css.row : undefined}
        onKeyDown={(e) => {
          if (e.key === 'Escape') setOpen(false);
        }}
      >
        {children}
        <Button
          type='text'
          aria-label={label}
          title={label}
          aria-expanded={open}
          aria-haspopup='menu'
          className={caption ? css.caption : css.icon}
          onClick={() => setOpen(!open)}
          icon={icon ?? <More />}
        >
          {caption}
        </Button>
      </div>
    </Dropdown>
  );
}

export const tabs = ['all', 'pinned', 'favorite', 'groups'] as const;
export const views = [...tabs, 'recent', 'running', 'unread', 'archived'] as const;

/** Keep view and bulk commands reachable from the default project tree. */
export function ViewMenu({
  view,
  changeView,
  tools,
  multi,
  refresh,
  onBots,
}: {
  view: View;
  changeView: (v: View) => void;
  tools: () => void;
  multi: () => void;
  refresh: () => void;
  onBots?: () => void;
}) {
  const t = useInboxWords();
  return (
    <Actions
      label={t.filter}
      icon={<MenuLinesIcon size={16} />}
      items={() => [
        ...views.map((v) => ({
          label: t[v],
          disabled: v !== 'archived' && view === v,
          icon: view === v ? <Check /> : v === 'archived' ? <Inbox /> : undefined,
          run: () => changeView(v === 'archived' && view === 'archived' ? 'all' : v),
        })),
        ...(onBots ? [{ label: t.bots, icon: <Robot />, run: onBots }] : []),
        { label: t.source, icon: <Filter />, run: tools },
        { label: t.multi, icon: <List />, run: multi },
        { label: t.reload, icon: <Refresh />, run: refresh },
      ]}
    />
  );
}
