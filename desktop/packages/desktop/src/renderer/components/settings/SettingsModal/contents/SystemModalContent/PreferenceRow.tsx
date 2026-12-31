/**
 * @license
 * Copyright 2025 AionUi (aionui.com)
 * SPDX-License-Identifier: Apache-2.0
 */

import React from 'react';

/**
 * Preference row component
 * Displays a label and control in a unified horizontal layout
 */
const PreferenceRow: React.FC<{
  label: string;
  children: React.ReactNode;
  description?: string;
}> = ({ label, children, description }) => (
  <div className='settings-preference flex flex-wrap items-center justify-between gap-x-16px gap-y-8px py-12px'>
    <div className='min-w-0 flex-1 basis-140px'>
      <div className='text-14px text-t-primary font-500'>{label}</div>
      {description && <div className='text-12px text-t-tertiary leading-18px mt-4px'>{description}</div>}
    </div>
    <div className='max-w-full min-w-0'>{children}</div>
  </div>
);

export default PreferenceRow;
