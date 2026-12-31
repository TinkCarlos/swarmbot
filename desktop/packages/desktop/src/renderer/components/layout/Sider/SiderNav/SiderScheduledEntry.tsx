/**
 * @license
 * Copyright 2025 AionUi (aionui.com)
 * SPDX-License-Identifier: Apache-2.0
 */

import React from 'react';
import { useTranslation } from 'react-i18next';
import { Button, Tooltip } from '@arco-design/web-react';
import { AlarmClock } from '@icon-park/react';
import classNames from 'classnames';
import type { SiderTooltipProps } from '@renderer/utils/ui/siderTooltip';

interface SiderScheduledEntryProps {
  isMobile: boolean;
  isActive: boolean;
  collapsed: boolean;
  siderTooltipProps: SiderTooltipProps;
  onClick: () => void;
}

const SiderScheduledEntry: React.FC<SiderScheduledEntryProps> = ({
  isMobile,
  isActive,
  collapsed,
  siderTooltipProps,
  onClick,
}) => {
  const { t } = useTranslation();

  return (
    <Tooltip {...siderTooltipProps} content={t('cron.scheduledTasks')} position='right'>
      <Button
        type='text'
        aria-label={t('cron.scheduledTasks')}
        aria-current={isActive ? 'page' : undefined}
        className={classNames(
          'sider-nav-action w-full',
          collapsed && 'sider-nav-icon',
          isMobile && 'sider-action-btn-mobile'
        )}
        onClick={onClick}
      >
        <span className='size-22px flex items-center justify-center shrink-0'>
          <AlarmClock theme='outline' size={collapsed ? 20 : 16} fill='currentColor' />
        </span>
        {!collapsed && (
          <span className='collapsed-hidden text-14px font-500 leading-24px truncate'>{t('cron.scheduledTasks')}</span>
        )}
      </Button>
    </Tooltip>
  );
};

export default SiderScheduledEntry;
