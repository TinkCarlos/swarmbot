/**
 * @license
 * Copyright 2025 AionUi (aionui.com)
 * SPDX-License-Identifier: Apache-2.0
 */

import { ipcBridge } from '@/common';
import { autoUpdaterService } from '../services/autoUpdaterService';

export function initUpdateBridge(): void {
  // The renderer falls back to manual updates after an automatic check fails.
  const { unavailable, restoreDownloadedUpdateIfAvailable, quitAndInstall } = autoUpdaterService;
  ipcBridge.update.check.provider(unavailable);
  ipcBridge.update.download.provider(unavailable);
  ipcBridge.update.cancelDownload.provider(unavailable);
  ipcBridge.update.consumeInstallerLastFailure.provider(async () => ({ success: true, data: null }));
  ipcBridge.autoUpdate.check.provider(unavailable);
  ipcBridge.autoUpdate.download.provider(unavailable);
  ipcBridge.autoUpdate.cancelDownload.provider(unavailable);
  ipcBridge.autoUpdate.restoreDownloaded.provider(restoreDownloadedUpdateIfAvailable);
  ipcBridge.autoUpdate.quitAndInstall.provider(quitAndInstall);
}
