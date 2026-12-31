/**
 * @license
 * Copyright 2025 AionUi (aionui.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/**
 * SettingsPageHeader — the shared header paradigm for settings pages.
 *
 * Layout (top to bottom):
 *   1. Title row: page title + description on the left, action slot on the right.
 *   2. Tabs (optional): underline tabs with an optional count badge.
 *
 * Pages own everything below the header (their list/content). This keeps the
 * title sizing, description, action placement, tab styling and responsive
 * breakpoints identical across Agents / Skills / Tools.
 */

import classNames from 'classnames';
import React from 'react';

export type SettingsPageTab = {
  key: string;
  label: string;
  /** Optional count badge shown after the label. */
  count?: number;
};

type SettingsPageHeaderProps = {
  title: React.ReactNode;
  /** Secondary description under the title; may contain inline links. */
  description?: React.ReactNode;
  /** Right-aligned action slot (search, create button, dropdowns, …). */
  actions?: React.ReactNode;
  tabs?: SettingsPageTab[];
  activeTab?: string;
  onTabChange?: (key: string) => void;
  /** Disable sticky behavior when the caller renders a fixed header outside its scroll body. */
  sticky?: boolean;
  /** Extra testid for the whole header block. */
  'data-testid'?: string;
};

const SettingsPageHeader: React.FC<SettingsPageHeaderProps> = ({
  title,
  description,
  actions,
  tabs,
  activeTab,
  onTabChange,
  sticky = true,
  'data-testid': dataTestId,
}) => {
  return (
    <div
      data-testid={dataTestId}
      className={classNames(
        'settings-page-header bg-base [overflow-wrap:anywhere]',
        !tabs?.length && 'pb-16px border-b border-solid border-[var(--border-light)]',
        sticky && 'sticky top-0 z-10 -mt-14px pt-14px md:-mt-32px md:pt-32px'
      )}
    >
      <div className='flex flex-wrap items-center justify-between gap-12px'>
        <h1 className='m-0 min-w-0 text-20px md:text-22px font-600 leading-[1.35] text-t-primary [overflow-wrap:anywhere]'>
          {title}
        </h1>
        {actions ? <div className='min-w-0 max-w-full flex flex-wrap items-center gap-8px'>{actions}</div> : null}
      </div>
      {description ? <p className='m-0 mt-8px text-13px leading-relaxed text-t-secondary'>{description}</p> : null}

      {tabs && tabs.length > 0 ? (
        <div
          className='mt-16px flex flex-wrap gap-x-24px gap-y-8px border-b border-solid border-border-2'
          role='tablist'
        >
          {tabs.map((tab) => {
            const isActive = tab.key === activeTab;
            return (
              <button
                key={tab.key}
                type='button'
                role='tab'
                aria-selected={isActive}
                data-testid={`settings-tab-${tab.key}`}
                onClick={() => onTabChange?.(tab.key)}
                className={classNames(
                  'relative inline-flex cursor-pointer items-center border-none bg-transparent px-2px py-10px text-14px leading-20px transition-colors',
                  isActive ? 'font-600 text-t-primary' : 'font-500 text-t-tertiary hover:text-t-secondary'
                )}
              >
                <span>{tab.label}</span>
                {typeof tab.count === 'number' ? (
                  <span
                    className={classNames(
                      'ms-6px inline-flex items-center text-12px font-500 tabular-nums',
                      isActive ? 'text-primary' : 'text-t-tertiary'
                    )}
                  >
                    {tab.count}
                  </span>
                ) : null}
                {isActive ? <span className='absolute inset-x-0 -bottom-1px h-2px rounded-2px bg-primary-6' /> : null}
              </button>
            );
          })}
        </div>
      ) : null}
    </div>
  );
};

export default SettingsPageHeader;
