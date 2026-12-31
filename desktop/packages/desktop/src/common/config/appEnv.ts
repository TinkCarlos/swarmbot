/**
 * @license
 * Copyright 2025 AionUi (aionui.com)
 * SPDX-License-Identifier: Apache-2.0
 */

import { getPlatformServices } from '@/common/platform';
import { hostSuffix } from './hostIdentity';

export function getEnvAwareName(baseName: string): string {
  return baseName + hostSuffix(getPlatformServices().paths.isPackaged());
}
