/**
 * @license
 * Copyright 2025 AionUi (aionui.com)
 * SPDX-License-Identifier: Apache-2.0
 */

import React from 'react';
import { useTranslation } from 'react-i18next';
import { Minus, Plus } from '@icon-park/react';
import { Button } from '@arco-design/web-react';

type FontSizeStepperProps = {
  value: number;
  min: number;
  max: number;
  step: number;
  defaultValue: number;
  resetLabel: string;
  onChange: (next: number) => void;
};

/** Integer-px font size stepper: − [value] + ↺ */
const FontSizeStepper: React.FC<FontSizeStepperProps> = ({
  value,
  min,
  max,
  step,
  defaultValue,
  resetLabel,
  onChange,
}) => {
  const { t } = useTranslation();
  // Defensive bound only; the parent already clamps via clampFontSize before persisting.
  const clamp = (n: number) => Math.min(max, Math.max(min, n));
  return (
    <div className='flex items-center gap-8px ms-auto'>
      <Button
        type='secondary'
        shape='circle'
        aria-label={t('settings.fontSizeDecrease')}
        icon={<Minus size='16' fill='currentColor' aria-hidden='true' />}
        className='flex shrink-0 items-center justify-center p-0'
        onClick={() => onChange(clamp(value - step))}
        disabled={value <= min}
      />
      <span className='text-13px text-t-primary text-center min-w-32px' style={{ fontVariantNumeric: 'tabular-nums' }}>
        {value}
      </span>
      <Button
        type='secondary'
        shape='circle'
        aria-label={t('settings.fontSizeIncrease')}
        icon={<Plus size='16' fill='currentColor' aria-hidden='true' />}
        className='flex shrink-0 items-center justify-center p-0'
        onClick={() => onChange(clamp(value + step))}
        disabled={value >= max}
      />
      <Button
        size='small'
        type='text'
        className='px-4px'
        onClick={() => onChange(defaultValue)}
        disabled={value === defaultValue}
      >
        {resetLabel}
      </Button>
    </div>
  );
};

export default FontSizeStepper;
