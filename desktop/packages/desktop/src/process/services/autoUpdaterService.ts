/**
 * @license
 * Copyright 2025 AionUi (aionui.com)
 * SPDX-License-Identifier: Apache-2.0
 */

import { UPDATE_DISABLED_MESSAGE } from './updateFeed';

export type { AutoUpdateStatus } from '@/common/update/updateTypes';

// Never instantiate electron-updater: it can discover a packaged feed and install on quit.
export const autoUpdaterService = {
  async unavailable() {
    return { success: false, msg: UPDATE_DISABLED_MESSAGE };
  },
  async restoreDownloadedUpdateIfAvailable() {
    return { success: false, msg: UPDATE_DISABLED_MESSAGE, data: { ready: false } };
  },
  async quitAndInstall(): Promise<void> {
    throw new Error(UPDATE_DISABLED_MESSAGE);
  },
};
