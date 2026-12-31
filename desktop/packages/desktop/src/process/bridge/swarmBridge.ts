import { SWARM_ATTACHMENT_BYTES, SWARM_MAX_ATTACHMENTS } from '../../common/config/constants';
import { officialDshCli } from '../../../../../swarm-adapter/shared/dsh-path';
import { app, dialog, ipcMain, shell, utilityProcess, type BrowserWindow, type IpcMainInvokeEvent } from 'electron';
import type {
  ActionResult,
  ProjectGitSummary,
  Reply,
  ScanResult,
  ShellKind,
  State,
  ToolUpdatesResult,
} from '@renderer/pages/swarm/types';
import { execFile, spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { promisify } from 'node:util';
import { createHash, randomBytes, randomUUID } from 'node:crypto';
import { accessSync, constants, existsSync, lstatSync, mkdirSync, realpathSync, statSync } from 'node:fs';
import path from 'node:path';
import type { Writable } from 'node:stream';
import { pathToFileURL } from 'node:url';
import { createInterface } from 'node:readline';
import { homedir, tmpdir } from 'node:os';
import { isPiDialogName, type SlashCommandCatalog } from '../../../../../swarm-adapter/shared/types';
import {
  buildAgentAuthStatus,
  cancelActiveBrowserLogin,
  isLocalAgent,
  LOCAL_AGENTS,
  removePiAuthProvider,
  runAgentInfoCommand,
  runCliLogout,
  runCodexApiKeyLogin,
  savePiApiKey,
  startCliBrowserLogin,
  type AgentAuthAction,
  type AgentAuthActionResult,
  type AgentHealthResult,
  type AgentInfoCommand,
  type AgentInfoResult,
  type LocalAgent,
} from './swarmAgentAuth';
import { callUdsV2, MAX_REQUEST_BYTES, type UdsV2Response } from './swarmUdsClient';

const INTERNAL_OPS: Record<string, string> = {
  importHistory: 'WorkbenchImportHistory',
};
const OP_MAP: Record<string, string> = {
  snapshot: 'WorkbenchSnapshot',
  createBot: 'WorkbenchCreateBot',
  updateBot: 'WorkbenchUpdateBot',
  deleteBot: 'WorkbenchDeleteBot',
  createGroup: 'WorkbenchCreateGroup',
  updateGroup: 'WorkbenchUpdateGroup',
  createSession: 'WorkbenchCreateSession',
  send: 'WorkbenchSend',
  stop: 'WorkbenchStop',
  addProject: 'WorkbenchAddProject',
  updateProject: 'WorkbenchUpdateProject',
  removeProject: 'WorkbenchRemoveProject',
  updateSessions: 'WorkbenchUpdateSessions',
  copySession: 'WorkbenchCopySession',
  readHistory: 'WorkbenchReadHistory',
  searchHistory: 'WorkbenchSearchHistory',
};
const OPS = new Set(Object.keys(OP_MAP));

export const REVIEW_OP_MAP = {
  listFiles: 'ListFiles',
  readFile: 'ReadFile',
  prepareAttachment: 'PrepareAttachment',
  prepareLocalAttachment: 'PrepareLocalAttachment',
  prepareWorkspaceScope: 'PrepareWorkspaceScope',
  changes: 'Changes',
  readChange: 'ReadChange',
  gitChanges: 'GitChanges',
  gitSides: 'GitSides',
  workspacePatch: 'WorkspacePatch',
  readSnapshot: 'ReadSnapshot',
  readHistory: 'ReadHistory',
  readFailureReports: 'ReadFailureReports',
  replaceRun: 'ReplaceRun',
  stopTurn: 'StopTurn',
  runEvents: 'RunEvents',
  readDiagnostics: 'ReadDiagnostics',
  searchHistory: 'SearchHistory',
  locateHit: 'LocateHit',
  readHitBlock: 'ReadHitBlock',
} as const;
export type ReviewOp = keyof typeof REVIEW_OP_MAP;
export type ReviewUdsOp = (typeof REVIEW_OP_MAP)[ReviewOp];
export type ReviewReply<T = Record<string, unknown>> =
  | { ok: true; requestId?: string; data: T }
  | { ok: false; requestId?: string; code: string; error: string; fields?: Record<string, string> };

export const STOP_REVIEW_OPS = new Set<ReviewOp>(['stopTurn']);

export const COLLAB_OP_MAP = {
  enterCollaboration: 'EnterCollaboration',
  directSubmit: 'DirectSubmit',
  delegateSubmit: 'DelegateSubmit',
  directHistory: 'DirectHistory',
  directSnapshot: 'DirectSnapshot',
  stopDirect: 'StopDirect',
  stopSelection: 'StopSelection',
  listBots: 'ListBots',
  dispatchBot: 'DispatchBot',
  getBotRuns: 'GetBotRuns',
  hotSwapSlot: 'HotSwapSlot',
  cancelBotRun: 'CancelBotRun',
  openBotManager: 'OpenBotManager',
  workbenchHealth: 'WorkbenchHealth',
  workbenchAgentOptions: 'WorkbenchAgentOptions',
  workbenchTestDispatch: 'WorkbenchTestDispatch',
  workbenchUpdateSettings: 'WorkbenchUpdateSettings',
  workbenchOnboarding: 'WorkbenchOnboarding',
  workbenchDiagnose: 'WorkbenchDiagnose',
  workbenchImportPreview: 'WorkbenchImportPreview',
  workbenchImportApply: 'WorkbenchImportApply',
  workbenchImportStatus: 'WorkbenchImportStatus',
  workbenchAccess: 'WorkbenchAccess',
  workbenchDelivery: 'WorkbenchDelivery',
  workbenchUpdate: 'WorkbenchUpdate',
} as const;
export type CollabOp = keyof typeof COLLAB_OP_MAP;
export type CollabUdsOp = (typeof COLLAB_OP_MAP)[CollabOp];
export type CollabReply<T = Record<string, unknown>> = ReviewReply<T>;

export const STOP_COLLAB_OPS = new Set<CollabOp>(['stopDirect', 'stopSelection', 'cancelBotRun']);
const COMMANDS_AGENTS = new Set<string>([...LOCAL_AGENTS, 'acp']);

const GLOBAL_FORBIDDEN_REVIEW_KEYS = new Set([
  'uid',
  'actor',
  'actorId',
  'dataDir',
  'dataRoot',
  'root',
  'rootPath',
  'targetRoot',
  'workspace',
  'workspaceDir',
  'workspacePath',
  'workspaceIdentity',
  'cwd',
  'cwdOverride',
  'binary',
  'executable',
  'cliCommand',
  'command',
  'shell',
  'proxy',
  'proxyUrl',
  'proxyKey',
  'token',
  'secret',
  'approved',
  'publishGranted',
  'granted',
  'gitDir',
  'commonDir',
  'alternates',
  'oid',
  'ref',
  'repo',
  'repoPath',
  'patch',
  'patchText',
  'patchContent',
  'patchBody',
  'rawPatch',
  'diff',
  'diffText',
  'fileContent',
  'contents',
  'content',
  'writeContent',
  '__proto__',
  'constructor',
  'prototype',
]);
const WORKSPACE_PATCH_FORBIDDEN_KEYS = new Set([
  'path',
  'paths',
  'changedPaths',
  'files',
  'subset',
  'policy',
  'entryId',
  'snapshot',
  'section',
  'target',
  'destination',
  'outputPath',
]);
const REPLACE_RUN_FORBIDDEN_KEYS = new Set([
  'permissionMode',
  'seatbeltProfile',
  'maxTotalTokens',
  'writeScopeGlobs',
  'forbiddenPatterns',
  'objectiveGates',
  'policy',
  'extraArgs',
  'useAcp',
]);
const COLLAB_EXTRA_FORBIDDEN_KEYS = new Set([
  'searchDirs',
  'source',
  'sourceRef',
  'remoteUrl',
  'permissionMode',
  'seatbeltProfile',
  'extraArgs',
  'useAcp',
  'probes',
]);
const ONBOARDING_ACTIONS = new Set(['status', 'detect', 'install', 'dismiss']);
const ONBOARDING_TOOLS = new Set<string>(LOCAL_AGENTS);
const ACCESS_ACTIONS = new Set(['status', 'open', 'close']);
const DELIVERY_ACTIONS = new Set(['preview', 'confirm']);
const UPDATE_ACTIONS = new Set(['checkUpdate', 'installUpdate', 'readUiChunk', 'reload']);
const BOT_MANAGER_VIEWS = new Set(['bots', 'runs', 'health', 'live']);
const COLLAB_MODES = new Set(['direct', 'test', 'delegate']);
const STOP_SELECTION_KINDS = new Set(['session', 'project', 'all']);
const DIRECTORY_GRANT_COLLAB_OPS = new Set<CollabOp>([
  'enterCollaboration',
  'directSubmit',
  'delegateSubmit',
  'dispatchBot',
  'workbenchTestDispatch',
]);
const GIT_SECTIONS = new Set(['staged', 'unstaged', 'untracked', 'conflict']);
const WORKSPACE_PATCH_ACTIONS = new Set(['prepare', 'discard', 'confirm', 'status']);
const SHA256_PATTERN = /^[0-9a-f]{64}$/;
const POS_DECIMAL_PATTERN = /^[1-9]\d{0,18}$/;
const NON_NEG_DECIMAL_PATTERN = /^(?:0|[1-9]\d{0,18})$/;
const TAB_ID_PATTERN = /^[a-zA-Z0-9_-]{1,64}$/;

function hasControlChars(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return true;
  }
  return false;
}
const MAX_IN_FLIGHT = 32;
const MAX_STOP_IN_FLIGHT = 16;
const MAX_TERMINALS_PER_SESSION = 8;
const MAX_TERMINALS_TOTAL = 32;
const TERMINAL_SIGKILL_DELAY_MS = 2_000;

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function isNonEmptyId(value: unknown, maxLen = 128): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= maxLen &&
    value.trim() === value &&
    !hasControlChars(value)
  );
}

function isDecimalSeq(value: unknown, allowZero = false): boolean {
  if (typeof value === 'string') {
    return allowZero ? NON_NEG_DECIMAL_PATTERN.test(value) : POS_DECIMAL_PATTERN.test(value);
  }
  return allowZero && typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function isNonNegativeInt(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function isIntInRange(value: unknown, min: number, max: number): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= min && value <= max;
}

export function isSafeRelativePath(value: unknown, allowEmpty = false): value is string {
  if (typeof value !== 'string') return false;
  if (value === '') return allowEmpty;
  if (Buffer.byteLength(value, 'utf8') > 512) return false;
  if (value.startsWith('/') || value.startsWith('\\') || value.startsWith('~')) return false;
  if (/^[a-zA-Z]:/.test(value)) return false;
  if (hasControlChars(value) || value.includes('\\')) return false;
  if (/%2[ef]|%5c/i.test(value)) return false;
  const segments = value.split('/');
  for (const seg of segments) {
    if (!seg || seg === '.' || seg === '..') return false;
    if (Buffer.byteLength(seg, 'utf8') > 128) return false;
    if (seg.toLowerCase() === '.git') return false;
  }
  return true;
}

function isStrictScopePath(value: unknown): value is string {
  if (!isSafeRelativePath(value, false)) return false;
  return value.split('/').every((seg) => !seg.startsWith('.') && seg.trim() === seg && !/[:~%]/.test(seg));
}

function validateHitKey(key: unknown, field = 'key'): string | null {
  if (!isPlainObject(key)) return `${field} 必须为对象`;
  if (!isNonEmptyId(key.groupId, 160)) return `${field}.groupId 无效`;
  if (!isNonEmptyId(key.turnId, 160)) return `${field}.turnId 无效`;
  if (!isNonEmptyId(key.messageId, 160)) return `${field}.messageId 无效`;
  if (typeof key.seq !== 'string' || !POS_DECIMAL_PATTERN.test(key.seq)) {
    return `${field}.seq 必须为正整数序号串`;
  }
  return null;
}

function validateWorkspaceScope(scope: unknown): string | null {
  if (!isPlainObject(scope)) return 'workspaceScope 必须为对象';
  if (scope.paths !== undefined) {
    if (!Array.isArray(scope.paths) || scope.paths.length > 32) {
      return 'workspaceScope.paths 最多 32 项';
    }
    const seen = new Set<string>();
    for (const p of scope.paths) {
      if (!isStrictScopePath(p) || seen.has(p)) {
        return 'workspaceScope.paths 包含非法或重复路径';
      }
      seen.add(p);
    }
  }
  if (scope.policy !== undefined) {
    if (!isPlainObject(scope.policy)) return 'workspaceScope.policy 必须为对象';
    const globs = scope.policy.write_scope_globs ?? scope.policy.writeScopeGlobs;
    if (globs !== undefined) {
      if (
        !Array.isArray(globs) ||
        globs.length > 64 ||
        globs.some((g) => typeof g !== 'string' || !g.trim() || g.length > 256 || hasControlChars(g))
      ) {
        return 'workspaceScope.policy.write_scope_globs 无效';
      }
    }
  }
  return null;
}

function scanReviewValue(
  value: unknown,
  depth: number,
  keyBudget: { left: number },
  options?: { allowRefAtRoot?: boolean; extraForbidden?: Set<string> }
): string | null {
  if (depth > 8) return '请求嵌套层级过深';
  if (value === null || typeof value === 'string' || typeof value === 'boolean') return null;
  if (typeof value === 'number') return Number.isFinite(value) ? null : '请求包含非法数值';
  if (Array.isArray(value)) {
    for (const item of value) {
      const err = scanReviewValue(item, depth + 1, keyBudget, options);
      if (err) return err;
    }
    return null;
  }
  if (!isPlainObject(value)) return '请求包含不受支持的数据类型';
  for (const key of Object.keys(value)) {
    keyBudget.left -= 1;
    if (keyBudget.left < 0) return '请求字段过多';
    const allowRef = Boolean(options?.allowRefAtRoot && depth === 0 && key === 'ref');
    if ((!allowRef && GLOBAL_FORBIDDEN_REVIEW_KEYS.has(key)) || options?.extraForbidden?.has(key)) {
      return `禁止传入受保护字段：${key}`;
    }
    const err = scanReviewValue(value[key], depth + 1, keyBudget, options);
    if (err) return err;
  }
  return null;
}

function validateGroupBinding(payload: Record<string, unknown>, requireGroupIdField: boolean): string | null {
  const hasTop = payload.groupId !== undefined;
  const hasBinding = payload.binding !== undefined;
  if (requireGroupIdField && !isNonEmptyId(payload.groupId)) return '缺少有效的 groupId';
  if (hasTop && !isNonEmptyId(payload.groupId)) return 'groupId 无效';
  if (hasBinding) {
    if (!isPlainObject(payload.binding) || !isNonEmptyId(payload.binding.groupId)) {
      return 'binding 缺少有效的 groupId';
    }
    if (hasTop && payload.binding.groupId !== payload.groupId) {
      return 'binding.groupId 与 groupId 不一致';
    }
  }
  if (!hasTop && !hasBinding) return '缺少有效的群组绑定';
  return null;
}

function validateExclusiveTurnScope(target: Record<string, unknown>, requireRunId: boolean): string | null {
  const hasDirect = target.directTurnId !== undefined;
  const hasGroup = target.groupId !== undefined || target.turnId !== undefined;
  if (hasDirect && hasGroup) return 'directTurnId 不能与 groupId/turnId 同时传入';
  if (hasDirect) {
    if (!isNonEmptyId(target.directTurnId)) return '缺少有效的 directTurnId';
  } else {
    if (!isNonEmptyId(target.groupId) || !isNonEmptyId(target.turnId)) return '缺少有效的 groupId 或 turnId';
  }
  if (requireRunId && !isNonEmptyId(target.runId)) return '缺少有效的 runId';
  return null;
}

function isMutatingReviewOp(op: ReviewOp, body: Record<string, unknown>): boolean {
  if (op === 'stopTurn' || op === 'replaceRun' || op === 'prepareAttachment') return true;
  if (op === 'workspacePatch') return body.action !== 'status';
  return false;
}

export type ValidatedReviewRequest =
  | {
      ok: true;
      op: ReviewOp;
      udsOp: ReviewUdsOp;
      attachmentData?: Uint8Array;
      body: Record<string, unknown>;
      intentId?: string;
      useStop: boolean;
      mutating: boolean;
    }
  | { ok: false; code: 'INVALID_REQUEST'; error: string; fields?: Record<string, string> };

const invalidReview = (error: string, field?: string): ValidatedReviewRequest => ({
  ok: false,
  code: 'INVALID_REQUEST',
  error,
  ...(field ? { fields: { [field]: error } } : {}),
});

export function validateReviewRequest(op: unknown, body: unknown, intentIdArg?: unknown): ValidatedReviewRequest {
  if (typeof op !== 'string' || !Object.prototype.hasOwnProperty.call(REVIEW_OP_MAP, op)) {
    return invalidReview('不支持的审阅操作', 'op');
  }
  if (!isPlainObject(body)) return invalidReview('审阅请求体必须为普通对象', 'body');
  const retained = body.retainedAssetIds;
  if ((op === 'prepareLocalAttachment' || op === 'prepareAttachment') && retained !== undefined) {
    const count = Array.isArray(body.paths) ? body.paths.length : 1;
    if (!Array.isArray(retained) || retained.length + count > SWARM_MAX_ATTACHMENTS ||
      retained.some((id) => typeof id !== 'string' || !/^att:[a-f0-9]{64}$/.test(id))) {
      return invalidReview('草稿附件引用无效', 'retainedAssetIds');
    }
  }
  if (op === 'prepareLocalAttachment') {
    const { name, bytes, groupId } = body;
    if (
      Object.keys(body).some((key) => !['name', 'bytes', 'groupId', 'retainedAssetIds'].includes(key)) || intentIdArg !== undefined ||
      (groupId !== undefined && !isNonEmptyId(groupId)) ||
      !isNonEmptyId(name, 128) || !isStrictScopePath(name) || name.includes('/') ||
      !(bytes instanceof Uint8Array) || !isIntInRange(bytes.byteLength, 1, SWARM_ATTACHMENT_BYTES)
    ) return invalidReview('请使用 16 MiB 以内的安全文本附件');
    return {
      ok: true, op, udsOp: REVIEW_OP_MAP[op], attachmentData: bytes,
      body: { name, ...(groupId ? { groupId } : {}), ...(retained ? { retainedAssetIds: retained } : {}) },
      useStop: false, mutating: true,
    };
  }

  const scanErr = scanReviewValue(body, 0, { left: 256 });
  if (scanErr) return invalidReview(scanErr);

  const bodyIntent = body.intentId;
  if (bodyIntent !== undefined && intentIdArg !== undefined && bodyIntent !== intentIdArg) {
    return invalidReview('intentId 不一致', 'intentId');
  }
  const rawIntent = intentIdArg !== undefined ? intentIdArg : bodyIntent;
  let intentId: string | undefined;
  if (rawIntent !== undefined) {
    if (!isNonEmptyId(rawIntent, 128)) return invalidReview('intentId 无效', 'intentId');
    intentId = rawIntent;
  }

  // Strip intentId from body so Rust #[serde(deny_unknown_fields)] structs only see domain fields.
  const payload: Record<string, unknown> = { ...body };
  delete payload.intentId;

  const reviewOp = op as ReviewOp;
  switch (reviewOp) {
    case 'listFiles': {
      const bindErr = validateGroupBinding(payload, true);
      if (bindErr) return invalidReview(bindErr, 'groupId');
      if ('path' in payload || 'paths' in payload) return invalidReview('listFiles 不接受 path/paths 字段', 'path');
      if (payload.parent !== undefined && !isSafeRelativePath(payload.parent, true)) {
        return invalidReview('parent 必须为安全相对路径', 'parent');
      }
      if (
        payload.name !== undefined &&
        (typeof payload.name !== 'string' || payload.name.length > 256 || hasControlChars(payload.name))
      ) {
        return invalidReview('文件名筛选参数无效', 'name');
      }
      if (payload.cursor !== undefined && !isNonEmptyId(payload.cursor, 512)) {
        return invalidReview('分页游标无效', 'cursor');
      }
      if (payload.limit !== undefined && !isIntInRange(payload.limit, 1, 100)) {
        return invalidReview('分页大小需在 1..100', 'limit');
      }
      break;
    }
    case 'readFile': {
      const bindErr = validateGroupBinding(payload, false);
      if (bindErr) return invalidReview(bindErr, 'groupId');
      if (!isSafeRelativePath(payload.path, false)) return invalidReview('path 必须为安全相对路径', 'path');
      if (payload.offset !== undefined && !isNonNegativeInt(payload.offset)) {
        return invalidReview('offset 必须为非负整数', 'offset');
      }
      break;
    }
    case 'prepareAttachment': {
      const bindErr = validateGroupBinding(payload, false);
      if (bindErr) return invalidReview(bindErr, 'groupId');
      if ('preview' in payload || 'text' in payload || 'body' in payload) {
        return invalidReview('附件校验不接受预览正文替身', 'preview');
      }
      const hasSingle = payload.path !== undefined;
      const hasMany = payload.paths !== undefined;
      if (hasSingle === hasMany) return invalidReview('请提供 path 或 paths', 'path');
      if (hasSingle) {
        if (!isStrictScopePath(payload.path)) return invalidReview('附件路径不符合安全相对路径规则', 'path');
      } else {
        if (!Array.isArray(payload.paths) || payload.paths.length < 1 || payload.paths.length > SWARM_MAX_ATTACHMENTS) {
          return invalidReview(`附件数量需在 1..${SWARM_MAX_ATTACHMENTS} 项`, 'paths');
        }
        const seen = new Set<string>();
        for (const p of payload.paths) {
          if (!isStrictScopePath(p) || seen.has(p)) {
            return invalidReview('附件路径无效或存在重复', 'paths');
          }
          seen.add(p);
        }
      }
      break;
    }
    case 'prepareWorkspaceScope': {
      const bindErr = validateGroupBinding(payload, false);
      if (bindErr) return invalidReview(bindErr, 'groupId');
      if ('preview' in payload || 'text' in payload || 'body' in payload) {
        return invalidReview('授权范围校验不接受预览正文替身', 'preview');
      }
      if (!Array.isArray(payload.paths) || payload.paths.length < 1 || payload.paths.length > 32) {
        return invalidReview('授权路径需为 1..32 项', 'paths');
      }
      const seen = new Set<string>();
      for (const p of payload.paths) {
        if (!isStrictScopePath(p) || seen.has(p)) {
          return invalidReview('授权路径不符合 F-09 安全规则或存在重复', 'paths');
        }
        seen.add(p);
      }
      break;
    }
    case 'changes': {
      const scopeErr = validateExclusiveTurnScope(payload, false);
      if (scopeErr) return invalidReview(scopeErr);
      if (payload.runIds !== undefined) {
        if (
          !Array.isArray(payload.runIds) ||
          payload.runIds.length < 1 ||
          payload.runIds.length > 20 ||
          payload.runIds.some((id) => !isNonEmptyId(id))
        ) {
          return invalidReview('runIds 需为 1..20 个有效标识', 'runIds');
        }
      }
      if (payload.cursor !== undefined && !isNonEmptyId(payload.cursor, 512)) {
        return invalidReview('分页游标无效', 'cursor');
      }
      if (payload.limit !== undefined && !isIntInRange(payload.limit, 1, 100)) {
        return invalidReview('分页大小需在 1..100', 'limit');
      }
      break;
    }
    case 'readChange': {
      if (payload.runKey !== undefined) {
        if (!isPlainObject(payload.runKey)) return invalidReview('runKey 必须为对象', 'runKey');
        if (
          payload.groupId !== undefined ||
          payload.turnId !== undefined ||
          payload.directTurnId !== undefined ||
          payload.runId !== undefined
        ) {
          return invalidReview('请勿混用 runKey 与顶层轮次标识', 'runKey');
        }
        const scopeErr = validateExclusiveTurnScope(payload.runKey, true);
        if (scopeErr) return invalidReview(scopeErr, 'runKey');
      } else {
        const scopeErr = validateExclusiveTurnScope(payload, true);
        if (scopeErr) return invalidReview(scopeErr);
      }
      if (!isNonEmptyId(payload.revision, 256)) return invalidReview('缺少有效的 revision', 'revision');
      if (payload.mode !== 'lines' && payload.mode !== 'raw') {
        return invalidReview('mode 仅支持 lines 或 raw', 'mode');
      }
      if (payload.path !== undefined && !isSafeRelativePath(payload.path, false)) {
        return invalidReview('path 必须为安全相对路径', 'path');
      }
      if (payload.offset !== undefined && !isNonNegativeInt(payload.offset)) {
        return invalidReview('offset 必须为非负整数', 'offset');
      }
      if (payload.limit !== undefined && !isIntInRange(payload.limit, 1, 1000)) {
        return invalidReview('limit 需在 1..1000', 'limit');
      }
      break;
    }
    case 'gitChanges': {
      const bindErr = validateGroupBinding(payload, true);
      if (bindErr) return invalidReview(bindErr, 'groupId');
      if ('path' in payload || 'paths' in payload || 'entryId' in payload || 'section' in payload) {
        return invalidReview('gitChanges 不接受任意路径或条目参数');
      }
      if (payload.cursor !== undefined && !isNonEmptyId(payload.cursor, 512)) {
        return invalidReview('分页游标无效', 'cursor');
      }
      if (payload.limit !== undefined && !isIntInRange(payload.limit, 1, 100)) {
        return invalidReview('分页大小需在 1..100', 'limit');
      }
      break;
    }
    case 'gitSides': {
      const bindErr = validateGroupBinding(payload, false);
      if (bindErr) return invalidReview(bindErr, 'groupId');
      if ('path' in payload || 'paths' in payload) {
        return invalidReview('gitSides 仅支持 entryId，禁止传入任意路径', 'path');
      }
      if (!isNonEmptyId(payload.snapshot, 256)) return invalidReview('缺少有效的 snapshot', 'snapshot');
      if (typeof payload.section !== 'string' || !GIT_SECTIONS.has(payload.section)) {
        return invalidReview('section 仅支持 staged/unstaged/untracked/conflict', 'section');
      }
      if (!isNonEmptyId(payload.entryId, 256)) return invalidReview('缺少有效的 entryId', 'entryId');
      if (payload.offset !== undefined && !isNonNegativeInt(payload.offset)) {
        return invalidReview('offset 必须为非负整数', 'offset');
      }
      break;
    }
    case 'workspacePatch': {
      for (const key of Object.keys(payload)) {
        if (WORKSPACE_PATCH_FORBIDDEN_KEYS.has(key)) {
          return invalidReview(`WorkspacePatch 禁止传入字段：${key}`, key);
        }
      }
      const action = payload.action;
      if (typeof action !== 'string' || !WORKSPACE_PATCH_ACTIONS.has(action)) {
        return invalidReview('WorkspacePatch 仅支持 prepare/discard/confirm/status', 'action');
      }
      const scopeErr = validateExclusiveTurnScope(payload, true);
      if (scopeErr) return invalidReview(scopeErr);

      if (action === 'prepare') {
        if ('confirm' in payload) return invalidReview('prepare 不能携带 confirm', 'confirm');
        if (!isNonEmptyId(payload.revision, 256)) return invalidReview('prepare 缺少有效的 revision', 'revision');
      } else if (action === 'discard') {
        if ('confirm' in payload) return invalidReview('discard 不能携带 confirm', 'confirm');
        if (payload.rejectBatch !== undefined && typeof payload.rejectBatch !== 'boolean') {
          return invalidReview('rejectBatch 必须为布尔值', 'rejectBatch');
        }
        const hasReviewId = isNonEmptyId(payload.reviewId, 128);
        const hasPatchId = isNonEmptyId(payload.patchId, 128);
        if (payload.rejectBatch === true ? !hasReviewId && !hasPatchId : !hasReviewId) {
          return invalidReview('discard 缺少有效的 reviewId', 'reviewId');
        }
      } else if (action === 'confirm') {
        if (payload.confirm !== true) return invalidReview('confirm 必须显式为 true', 'confirm');
        if (!isNonEmptyId(payload.patchId, 128)) return invalidReview('confirm 缺少有效的 patchId', 'patchId');
        if (typeof payload.sha256 !== 'string' || !SHA256_PATTERN.test(payload.sha256)) {
          return invalidReview('confirm 需要 64 位小写十六进制 sha256', 'sha256');
        }
        if (!isNonEmptyId(payload.reviewId, 128)) return invalidReview('confirm 缺少有效的 reviewId', 'reviewId');
        if (!isDecimalSeq(payload.applySeq, true)) return invalidReview('confirm 缺少有效的 applySeq', 'applySeq');
      } else if (action === 'status') {
        if ('confirm' in payload) return invalidReview('status 不能携带 confirm', 'confirm');
        if (!isNonEmptyId(payload.patchId, 128)) return invalidReview('status 缺少有效的 patchId', 'patchId');
        if (typeof payload.sha256 !== 'string' || !SHA256_PATTERN.test(payload.sha256)) {
          return invalidReview('status 需要 64 位小写十六进制 sha256', 'sha256');
        }
        if (payload.applySeq !== undefined && !isDecimalSeq(payload.applySeq, true)) {
          return invalidReview('applySeq 无效', 'applySeq');
        }
      }
      break;
    }
    case 'readSnapshot': {
      if (!isNonEmptyId(payload.groupId)) return invalidReview('缺少有效的 groupId', 'groupId');
      if (payload.turnId !== undefined && !isNonEmptyId(payload.turnId)) {
        return invalidReview('turnId 无效', 'turnId');
      }
      if (payload.watchSeqs !== undefined) {
        if (
          !Array.isArray(payload.watchSeqs) ||
          payload.watchSeqs.length > 100 ||
          payload.watchSeqs.some((s) => !isDecimalSeq(s, false))
        ) {
          return invalidReview('watchSeqs 最多 100 条正整数序号串', 'watchSeqs');
        }
      }
      if (payload.limit !== undefined && !isIntInRange(payload.limit, 1, 100)) {
        return invalidReview('limit 需在 1..100', 'limit');
      }
      break;
    }
    case 'readHistory': {
      if (payload.view !== undefined && payload.view !== 'workbench') return invalidReview('历史视图无效', 'view');
      if (!isNonEmptyId(payload.groupId)) return invalidReview('缺少有效的 groupId', 'groupId');
      if (payload.view === 'workbench' && payload.runId !== undefined) return invalidReview('请使用消息序号定位');
      if (payload.diffIndex !== undefined &&
        (payload.view !== 'workbench' || payload.seq === undefined || !isNonNegativeInt(payload.diffIndex))) {
        return invalidReview('文件序号无效', 'diffIndex');
      }
      const selectors = ['beforeSeq', 'afterSeq', 'seq', 'runId'].filter((k) => payload[k] !== undefined);
      if (selectors.length > 1) return invalidReview('分页或定位条件互斥');
      for (const k of ['beforeSeq', 'afterSeq', 'seq'] as const) {
        if (payload[k] !== undefined && !isDecimalSeq(payload[k], false)) {
          return invalidReview(`${k} 须为正十进制序号串`, k);
        }
      }
      if (payload.runId !== undefined && !isNonEmptyId(payload.runId)) {
        return invalidReview('runId 无效', 'runId');
      }
      if (payload.limit !== undefined && !isIntInRange(payload.limit, 1, 100)) {
        return invalidReview('limit 需在 1..100', 'limit');
      }
      break;
    }
    case 'readFailureReports': {
      if (!isNonEmptyId(payload.groupId) || !isNonEmptyId(payload.turnId)) {
        return invalidReview('缺少有效的 groupId 或 turnId');
      }
      break;
    }
    case 'replaceRun': {
      for (const key of Object.keys(payload)) {
        if (REPLACE_RUN_FORBIDDEN_KEYS.has(key)) {
          return invalidReview(`replaceRun 禁止传入提权字段：${key}`, key);
        }
      }
      if (!isNonEmptyId(payload.groupId) || !isNonEmptyId(payload.turnId) || !isNonEmptyId(payload.runId)) {
        return invalidReview('replaceRun 缺少有效的 groupId/turnId/runId');
      }
      if (payload.botId !== undefined && !isNonEmptyId(payload.botId, 64)) {
        return invalidReview('botId 无效', 'botId');
      }
      if (payload.newBotId !== undefined && !isNonEmptyId(payload.newBotId, 64)) {
        return invalidReview('newBotId 无效', 'newBotId');
      }
      if (payload.expectedSlotEpoch !== undefined && !isIntInRange(payload.expectedSlotEpoch, 1, 1000)) {
        return invalidReview('expectedSlotEpoch 无效', 'expectedSlotEpoch');
      }
      if (
        payload.revisedTask !== undefined &&
        (typeof payload.revisedTask !== 'string' ||
          payload.revisedTask.trim().length === 0 ||
          payload.revisedTask.length > 16384)
      ) {
        return invalidReview('revisedTask 须为 1..16384 字符的非空文本', 'revisedTask');
      }
      if (payload.botId === undefined && payload.newBotId === undefined && payload.expectedSlotEpoch === undefined) {
        return invalidReview('replaceRun 需要指定替换目标 botId/newBotId 或 expectedSlotEpoch', 'botId');
      }
      break;
    }
    case 'stopTurn': {
      if (!isNonEmptyId(payload.groupId) || !isNonEmptyId(payload.turnId)) {
        return invalidReview('stopTurn 缺少有效的 groupId 或 turnId');
      }
      break;
    }
    case 'runEvents': {
      if (!isNonEmptyId(payload.rootRunId, 160)) return invalidReview('缺少有效的 rootRunId', 'rootRunId');
      if (payload.groupId !== undefined && !isNonEmptyId(payload.groupId)) {
        return invalidReview('groupId 无效', 'groupId');
      }
      if (payload.turnId !== undefined && !isNonEmptyId(payload.turnId)) {
        return invalidReview('turnId 无效', 'turnId');
      }
      if (payload.runId !== undefined && !isNonEmptyId(payload.runId)) {
        return invalidReview('runId 无效', 'runId');
      }
      if (payload.limit !== undefined && !isIntInRange(payload.limit, 1, 300)) {
        return invalidReview('limit 需在 1..300', 'limit');
      }
      if (payload.afterSeqByRun !== undefined) {
        if (!isPlainObject(payload.afterSeqByRun)) return invalidReview('afterSeqByRun 须为对象', 'afterSeqByRun');
        for (const [k, v] of Object.entries(payload.afterSeqByRun)) {
          if (!isNonEmptyId(k) || !isNonNegativeInt(v)) {
            return invalidReview('afterSeqByRun 键或序号无效', 'afterSeqByRun');
          }
        }
      }
      break;
    }
    case 'readDiagnostics': {
      if (payload.limit !== undefined && !isIntInRange(payload.limit, 1, 128)) {
        return invalidReview('limit 需在 1..128', 'limit');
      }
      break;
    }
    case 'searchHistory': {
      if (
        typeof payload.needle !== 'string' ||
        payload.needle.trim().length === 0 ||
        payload.needle.length > 512 ||
        hasControlChars(payload.needle)
      ) {
        return invalidReview('needle 须为 1..512 字符的非空检索词', 'needle');
      }
      if (payload.cursor !== undefined && !isNonEmptyId(payload.cursor, 512)) {
        return invalidReview('cursor 无效', 'cursor');
      }
      if (payload.limit !== undefined && !isIntInRange(payload.limit, 1, 100)) {
        return invalidReview('limit 需在 1..100', 'limit');
      }
      break;
    }
    case 'locateHit': {
      const keyErr = validateHitKey(payload.key);
      if (keyErr) return invalidReview(keyErr, 'key');
      if (
        typeof payload.needle !== 'string' ||
        payload.needle.trim().length === 0 ||
        payload.needle.length > 512 ||
        hasControlChars(payload.needle)
      ) {
        return invalidReview('needle 须为 1..512 字符的非空检索词', 'needle');
      }
      if (typeof payload.bodySha !== 'string' || !SHA256_PATTERN.test(payload.bodySha)) {
        return invalidReview('bodySha 须为 64 位小写十六进制摘要', 'bodySha');
      }
      if (
        !Array.isArray(payload.hitRange) ||
        payload.hitRange.length !== 2 ||
        !isNonNegativeInt(payload.hitRange[0]) ||
        !isNonNegativeInt(payload.hitRange[1]) ||
        payload.hitRange[0] >= payload.hitRange[1]
      ) {
        return invalidReview('hitRange 须为两个非负递增整数', 'hitRange');
      }
      break;
    }
    case 'readHitBlock': {
      const keyErr = validateHitKey(payload.key);
      if (keyErr) return invalidReview(keyErr, 'key');
      if (typeof payload.bodySha !== 'string' || !SHA256_PATTERN.test(payload.bodySha)) {
        return invalidReview('bodySha 须为 64 位小写十六进制摘要', 'bodySha');
      }
      if (!isNonNegativeInt(payload.offset)) {
        return invalidReview('offset 必须为非负整数', 'offset');
      }
      if (payload.limit !== undefined && !isIntInRange(payload.limit, 1, 65536)) {
        return invalidReview('limit 需在 1..65536', 'limit');
      }
      break;
    }
  }

  return {
    ok: true,
    op: reviewOp,
    udsOp: REVIEW_OP_MAP[reviewOp],
    body: payload,
    ...(intentId ? { intentId } : {}),
    useStop: STOP_REVIEW_OPS.has(reviewOp),
    mutating: isMutatingReviewOp(reviewOp, payload),
  };
}

export type ValidatedCollabRequest =
  | {
      ok: true;
      op: CollabOp;
      udsOp: CollabUdsOp;
      body: Record<string, unknown>;
      intentId?: string;
      useStop: boolean;
      mutating: boolean;
    }
  | { ok: false; code: 'INVALID_REQUEST'; error: string; fields?: Record<string, string> };

const invalidCollab = (error: string, field?: string): ValidatedCollabRequest => ({
  ok: false,
  code: 'INVALID_REQUEST',
  error,
  ...(field ? { fields: { [field]: error } } : {}),
});

function isMutatingCollabOp(op: CollabOp, body: Record<string, unknown>): boolean {
  switch (op) {
    case 'enterCollaboration':
    case 'directSubmit':
    case 'delegateSubmit':
    case 'stopDirect':
    case 'dispatchBot':
    case 'hotSwapSlot':
    case 'cancelBotRun':
    case 'workbenchTestDispatch':
    case 'workbenchUpdateSettings':
    case 'workbenchImportApply':
      return true;
    case 'stopSelection':
      return body.confirm === true;
    case 'workbenchOnboarding':
      return body.action !== undefined && body.action !== 'status';
    case 'workbenchDiagnose':
      return body.runGc === true;
    case 'workbenchAccess':
      return body.action === 'open' || body.action === 'close';
    case 'workbenchDelivery':
      return body.action === 'confirm';
    case 'workbenchUpdate':
      return body.action === 'installUpdate' || body.action === 'reload';
    default:
      return false;
  }
}

export function validateCollabRequest(op: unknown, body: unknown, intentIdArg?: unknown): ValidatedCollabRequest {
  if (typeof op !== 'string' || !Object.prototype.hasOwnProperty.call(COLLAB_OP_MAP, op)) {
    return invalidCollab('不支持的协作操作', 'op');
  }
  if (!isPlainObject(body)) return invalidCollab('协作请求体必须为普通对象', 'body');

  const collabOp = op as CollabOp;
  const scanErr = scanReviewValue(
    body,
    0,
    { left: 256 },
    {
      allowRefAtRoot: collabOp === 'stopSelection',
      extraForbidden: COLLAB_EXTRA_FORBIDDEN_KEYS,
    }
  );
  if (scanErr) return invalidCollab(scanErr);

  const bodyIntent = body.intentId;
  if (bodyIntent !== undefined && intentIdArg !== undefined && bodyIntent !== intentIdArg) {
    return invalidCollab('intentId 不一致', 'intentId');
  }
  const rawIntent = intentIdArg !== undefined ? intentIdArg : bodyIntent;
  let intentId: string | undefined;
  if (rawIntent !== undefined) {
    if (!isNonEmptyId(rawIntent, 128)) return invalidCollab('intentId 无效', 'intentId');
    intentId = rawIntent;
  }

  const payload: Record<string, unknown> = { ...body };
  delete payload.intentId;

  const validateSubmitFields = (isDelegate: boolean): string | null => {
    const botKey = isDelegate ? (payload.controllerRef !== undefined ? 'controllerRef' : 'botId') : 'botId';
    if (!isNonEmptyId(payload[botKey], 64)) return `缺少有效的 ${botKey}`;
    if (typeof payload.task !== 'string' || payload.task.trim().length === 0 || payload.task.length > 65536) {
      return 'task 须为 1..65536 字符的非空文本';
    }
    if (isDelegate) {
      if (!isNonEmptyId(payload.hostRef, 128)) return 'DelegateSubmit 缺少有效的 hostRef';
      if (
        !Array.isArray(payload.allowedBotIds) ||
        payload.allowedBotIds.length < 1 ||
        payload.allowedBotIds.length > 64 ||
        payload.allowedBotIds.some((id) => !isNonEmptyId(id, 64))
      ) {
        return 'DelegateSubmit 的 allowedBotIds 须为 1..64 个有效 Bot ID';
      }
    } else {
      if (payload.hostRef !== undefined && !isNonEmptyId(payload.hostRef, 128)) return 'hostRef 无效';
      if (payload.sessionId !== undefined && !isNonEmptyId(payload.sessionId, 128)) return 'sessionId 无效';
      if (
        payload.allowedBotIds !== undefined &&
        (!Array.isArray(payload.allowedBotIds) ||
          payload.allowedBotIds.length > 64 ||
          payload.allowedBotIds.some((id) => !isNonEmptyId(id, 64)))
      ) {
        return 'allowedBotIds 最多 64 个有效 Bot ID';
      }
    }
    if (payload.projectId !== undefined && !isNonEmptyId(payload.projectId, 128)) return 'projectId 无效';
    if (payload.directory !== undefined && !isNonEmptyId(payload.directory, 128)) return 'directory 授权引用无效';
    if (payload.rootGrantRef !== undefined && !isNonEmptyId(payload.rootGrantRef, 128)) {
      return 'rootGrantRef 无效';
    }
    if (payload.grantEpoch !== undefined && !isNonEmptyId(payload.grantEpoch, 64)) return 'grantEpoch 无效';
    if (payload.workspaceScope !== undefined) {
      const scopeErr = validateWorkspaceScope(payload.workspaceScope);
      if (scopeErr) return scopeErr;
    }
    const profiles = payload.profileKeys ?? payload.models;
    if (profiles !== undefined && (!Array.isArray(profiles) || profiles.length < 2 || profiles.length > 5)) {
      return 'profileKeys 比较档位须为 2..5 项';
    }
    if (payload.waitMs !== undefined && !isIntInRange(payload.waitMs, 0, 150000)) {
      return 'waitMs 须在 0..150000';
    }
    return null;
  };

  switch (collabOp) {
    case 'enterCollaboration': {
      if (payload.active !== undefined && typeof payload.active !== 'boolean') {
        return invalidCollab('active 必须为布尔值', 'active');
      }
      const mode = payload.mode ?? payload.kind;
      if (mode !== undefined && (typeof mode !== 'string' || !COLLAB_MODES.has(mode))) {
        return invalidCollab('mode 仅支持 direct、test 或 delegate', 'mode');
      }
      if (mode === 'delegate' && !isNonEmptyId(payload.hostRef, 128)) {
        return invalidCollab('delegate 模式必须提供有效的 hostRef', 'hostRef');
      }
      if (payload.hostRef !== undefined && !isNonEmptyId(payload.hostRef, 128)) {
        return invalidCollab('hostRef 无效', 'hostRef');
      }
      if (
        payload.title !== undefined &&
        (typeof payload.title !== 'string' || payload.title.length > 512 || hasControlChars(payload.title))
      ) {
        return invalidCollab('title 无效', 'title');
      }
      if (payload.projectRef !== undefined && !isNonEmptyId(payload.projectRef, 128)) {
        return invalidCollab('projectRef 无效', 'projectRef');
      }
      if (payload.projectId !== undefined && !isNonEmptyId(payload.projectId, 128)) {
        return invalidCollab('projectId 无效', 'projectId');
      }
      if (payload.directory !== undefined && !isNonEmptyId(payload.directory, 128)) {
        return invalidCollab('directory 授权引用无效', 'directory');
      }
      if (payload.workspaceScope !== undefined) {
        const scopeErr = validateWorkspaceScope(payload.workspaceScope);
        if (scopeErr) return invalidCollab(scopeErr, 'workspaceScope');
      }
      break;
    }
    case 'directSubmit':
    case 'dispatchBot':
    case 'workbenchTestDispatch': {
      const err = validateSubmitFields(false);
      if (err) return invalidCollab(err);
      break;
    }
    case 'delegateSubmit': {
      const err = validateSubmitFields(true);
      if (err) return invalidCollab(err);
      break;
    }
    case 'directHistory': {
      if (payload.hostRef !== undefined && !isNonEmptyId(payload.hostRef, 128)) {
        return invalidCollab('hostRef 无效', 'hostRef');
      }
      if (payload.before !== undefined && !isNonEmptyId(payload.before, 128)) {
        return invalidCollab('before 游标无效', 'before');
      }
      if (payload.limit !== undefined && !isIntInRange(payload.limit, 1, 100)) {
        return invalidCollab('limit 需在 1..100', 'limit');
      }
      break;
    }
    case 'directSnapshot':
    case 'stopDirect': {
      if (!isNonEmptyId(payload.directTurnId, 128)) {
        return invalidCollab('缺少有效的 directTurnId', 'directTurnId');
      }
      break;
    }
    case 'stopSelection': {
      if (typeof payload.kind !== 'string' || !STOP_SELECTION_KINDS.has(payload.kind)) {
        return invalidCollab('kind 仅支持 session、project 或 all', 'kind');
      }
      if ((payload.kind === 'session' || payload.kind === 'project') && !isNonEmptyId(payload.ref, 128)) {
        return invalidCollab('session/project 停止必须提供有效的 ref', 'ref');
      }
      if (payload.kind === 'all' && payload.ref !== undefined && !isNonEmptyId(payload.ref, 128)) {
        return invalidCollab('ref 无效', 'ref');
      }
      if (payload.confirm !== undefined && typeof payload.confirm !== 'boolean') {
        return invalidCollab('confirm 必须为布尔值', 'confirm');
      }
      if (payload.confirm === true && !isNonEmptyId(payload.selectionDigest, 128)) {
        return invalidCollab('确认批停必须提供 selectionDigest', 'selectionDigest');
      }
      if (payload.selectionDigest !== undefined && !isNonEmptyId(payload.selectionDigest, 128)) {
        return invalidCollab('selectionDigest 无效', 'selectionDigest');
      }
      break;
    }
    case 'listBots': {
      if (payload.includeDisabled !== undefined && typeof payload.includeDisabled !== 'boolean') {
        return invalidCollab('includeDisabled 必须为布尔值', 'includeDisabled');
      }
      break;
    }
    case 'getBotRuns': {
      for (const k of ['botId', 'runId', 'projectId', 'rootRunId'] as const) {
        if (payload[k] !== undefined && !isNonEmptyId(payload[k], 160)) {
          return invalidCollab(`${k} 无效`, k);
        }
      }
      if (payload.limit !== undefined && !isIntInRange(payload.limit, 1, 200)) {
        return invalidCollab('limit 需在 1..200', 'limit');
      }
      if (payload.includeChildren !== undefined && typeof payload.includeChildren !== 'boolean') {
        return invalidCollab('includeChildren 必须为布尔值', 'includeChildren');
      }
      if (payload.afterEventId !== undefined && !isNonNegativeInt(payload.afterEventId)) {
        return invalidCollab('afterEventId 必须为非负整数', 'afterEventId');
      }
      break;
    }
    case 'hotSwapSlot': {
      if (payload.slotId === undefined && payload.runId === undefined) {
        return invalidCollab('hotSwapSlot 需要 slotId 或 runId');
      }
      if (payload.slotId !== undefined && !isNonEmptyId(payload.slotId, 128)) {
        return invalidCollab('slotId 无效', 'slotId');
      }
      if (payload.runId !== undefined && !isNonEmptyId(payload.runId, 128)) {
        return invalidCollab('runId 无效', 'runId');
      }
      if (payload.newBotId !== undefined && !isNonEmptyId(payload.newBotId, 64)) {
        return invalidCollab('newBotId 无效', 'newBotId');
      }
      if (payload.expectedRunId !== undefined && !isNonEmptyId(payload.expectedRunId, 128)) {
        return invalidCollab('expectedRunId 无效', 'expectedRunId');
      }
      if (payload.expectedEpoch !== undefined && !isIntInRange(payload.expectedEpoch, 1, 1000)) {
        return invalidCollab('expectedEpoch 需在 1..1000', 'expectedEpoch');
      }
      if (
        payload.revisedTask !== undefined &&
        (typeof payload.revisedTask !== 'string' ||
          payload.revisedTask.trim().length === 0 ||
          payload.revisedTask.length > 16384)
      ) {
        return invalidCollab('revisedTask 须为 1..16384 字符的非空文本', 'revisedTask');
      }
      if (
        payload.progressSummary !== undefined &&
        (typeof payload.progressSummary !== 'string' ||
          payload.progressSummary.trim().length === 0 ||
          payload.progressSummary.length > 3000)
      ) {
        return invalidCollab('progressSummary 须为 1..3000 字符的非空文本', 'progressSummary');
      }
      if (
        payload.reason !== undefined &&
        (typeof payload.reason !== 'string' || payload.reason.length > 400 || hasControlChars(payload.reason))
      ) {
        return invalidCollab('reason 最多 400 字符', 'reason');
      }
      break;
    }
    case 'cancelBotRun': {
      if (payload.all !== undefined && typeof payload.all !== 'boolean') {
        return invalidCollab('all 必须为布尔值', 'all');
      }
      if (payload.cascade !== undefined && typeof payload.cascade !== 'boolean') {
        return invalidCollab('cascade 必须为布尔值', 'cascade');
      }
      if (payload.all === true && payload.runId !== undefined) {
        return invalidCollab('不能同时指定 runId 与 all=true', 'runId');
      }
      if (payload.all !== true && !isNonEmptyId(payload.runId, 128)) {
        return invalidCollab('请指定 runId 或 all=true', 'runId');
      }
      if (payload.projectId !== undefined && !isNonEmptyId(payload.projectId, 128)) {
        return invalidCollab('projectId 无效', 'projectId');
      }
      if (payload.selectionDigest !== undefined && !isNonEmptyId(payload.selectionDigest, 128)) {
        return invalidCollab('selectionDigest 无效', 'selectionDigest');
      }
      break;
    }
    case 'openBotManager': {
      if (payload.view !== undefined && (typeof payload.view !== 'string' || !BOT_MANAGER_VIEWS.has(payload.view))) {
        return invalidCollab('view 仅支持 bots、runs、health 或 live', 'view');
      }
      break;
    }
    case 'workbenchHealth':
    case 'workbenchAgentOptions': {
      if (payload.agent !== undefined && (typeof payload.agent !== 'string' || !COMMANDS_AGENTS.has(payload.agent))) {
        return invalidCollab('agent 无效', 'agent');
      }
      break;
    }
    case 'workbenchUpdateSettings': {
      for (const k of [
        'pluginEnabled',
        'allEnabled',
        'autoUpdate',
        'cancelActiveRuns',
        'groupEngineV2',
        'nativeSessionV4',
        'contextV4',
        'dispatchV4',
        'executionV4',
        'executionV5',
      ] as const) {
        if (payload[k] !== undefined && typeof payload[k] !== 'boolean') {
          return invalidCollab(`${k} 必须为布尔值`, k);
        }
      }
      if (payload.locale !== undefined && payload.locale !== 'zh' && payload.locale !== 'en') {
        return invalidCollab('locale 仅支持 zh 或 en', 'locale');
      }
      if (
        payload.theme !== undefined &&
        payload.theme !== 'system' &&
        payload.theme !== 'light' &&
        payload.theme !== 'dark'
      ) {
        return invalidCollab('theme 仅支持 system、light 或 dark', 'theme');
      }
      if (
        payload.greetingStrategy !== undefined &&
        (typeof payload.greetingStrategy !== 'string' ||
          !['light', 'preset', 'native'].includes(payload.greetingStrategy))
      ) {
        return invalidCollab('greetingStrategy 须为 light、preset 或 native', 'greetingStrategy');
      }
      if (payload.maxConcurrentPerAccount !== undefined && !isIntInRange(payload.maxConcurrentPerAccount, 1, 50)) {
        return invalidCollab('maxConcurrentPerAccount 须在 1..50', 'maxConcurrentPerAccount');
      }
      if (payload.maxAccountTokens !== undefined && !isIntInRange(payload.maxAccountTokens, 0, Number.MAX_SAFE_INTEGER)) {
        return invalidCollab('maxAccountTokens 须为非负安全整数', 'maxAccountTokens');
      }
      if (payload.maxConcurrentGlobal !== undefined && !isIntInRange(payload.maxConcurrentGlobal, 1, 50)) {
        return invalidCollab('maxConcurrentGlobal 须在 1..50', 'maxConcurrentGlobal');
      }
      if (payload.maxConcurrentPerEngine !== undefined && !isIntInRange(payload.maxConcurrentPerEngine, 1, 30)) {
        return invalidCollab('maxConcurrentPerEngine 须在 1..30', 'maxConcurrentPerEngine');
      }
      if (payload.maxConcurrentPerBot !== undefined && !isIntInRange(payload.maxConcurrentPerBot, 1, 5)) {
        return invalidCollab('maxConcurrentPerBot 须在 1..5', 'maxConcurrentPerBot');
      }
      if (payload.maxRunsRetained !== undefined && !isIntInRange(payload.maxRunsRetained, 20, 5000)) {
        return invalidCollab('maxRunsRetained 须在 20..5000', 'maxRunsRetained');
      }
      break;
    }
    case 'workbenchOnboarding': {
      const action = payload.action ?? 'status';
      if (typeof action !== 'string' || !ONBOARDING_ACTIONS.has(action)) {
        return invalidCollab('onboarding action 无效', 'action');
      }
      for (const k of ['dismissed', 'undismiss', 'autoWire'] as const) {
        if (payload[k] !== undefined && typeof payload[k] !== 'boolean') {
          return invalidCollab(`${k} 必须为布尔值`, k);
        }
      }
      if (action === 'install') {
        if (
          !Array.isArray(payload.tools) ||
          payload.tools.length < 1 ||
          payload.tools.length > ONBOARDING_TOOLS.size ||
          new Set(payload.tools).size !== payload.tools.length ||
          payload.tools.some((t) => typeof t !== 'string' || !ONBOARDING_TOOLS.has(t))
        ) {
          return invalidCollab('tools 须为 1..7 项去重的合法工具名', 'tools');
        }
      }
      break;
    }
    case 'workbenchDiagnose': {
      if (payload.runGc !== undefined && typeof payload.runGc !== 'boolean') {
        return invalidCollab('runGc 必须为布尔值', 'runGc');
      }
      if (payload.runGc === true && !isNonEmptyId(payload.previewToken, 128)) {
        return invalidCollab('执行 GC 必须提供有效的 previewToken', 'previewToken');
      }
      if (payload.previewToken !== undefined && !isNonEmptyId(payload.previewToken, 128)) {
        return invalidCollab('previewToken 无效', 'previewToken');
      }
      break;
    }
    case 'workbenchImportPreview': {
      if (Object.keys(payload).length > 0) {
        return invalidCollab('workbenchImportPreview 不接受额外参数');
      }
      break;
    }
    case 'workbenchImportApply': {
      if (!isNonEmptyId(payload.batchId, 128)) return invalidCollab('缺少有效的 batchId', 'batchId');
      if (typeof payload.sourceSha !== 'string' || !SHA256_PATTERN.test(payload.sourceSha)) {
        return invalidCollab('sourceSha 须为 64 位小写十六进制摘要', 'sourceSha');
      }
      if (!isDecimalSeq(payload.localRev, false)) return invalidCollab('localRev 无效', 'localRev');
      if (payload.confirm !== true) return invalidCollab('confirm 必须显式为 true', 'confirm');
      if (payload.selection !== undefined) {
        if (
          !Array.isArray(payload.selection) ||
          payload.selection.length > 500 ||
          payload.selection.some((id) => !isNonEmptyId(id, 64))
        ) {
          return invalidCollab('selection 最多 500 个有效 Bot ID', 'selection');
        }
      }
      break;
    }
    case 'workbenchImportStatus': {
      if (!isNonEmptyId(payload.batchId, 128)) return invalidCollab('缺少有效的 batchId', 'batchId');
      break;
    }
    case 'workbenchAccess': {
      if (typeof payload.action !== 'string' || !ACCESS_ACTIONS.has(payload.action)) {
        return invalidCollab('workbenchAccess 仅支持 status/open/close', 'action');
      }
      break;
    }
    case 'workbenchDelivery': {
      if (typeof payload.action !== 'string' || !DELIVERY_ACTIONS.has(payload.action)) {
        return invalidCollab('workbenchDelivery 仅支持 preview/confirm', 'action');
      }
      const hasDirect = payload.directTurnId !== undefined;
      const hasGroup = payload.groupId !== undefined || payload.turnId !== undefined;
      if (hasDirect === hasGroup) {
        return invalidCollab('请互斥指定 groupId+turnId 或 directTurnId');
      }
      if (hasDirect) {
        if (!isNonEmptyId(payload.directTurnId, 128)) {
          return invalidCollab('缺少有效的 directTurnId', 'directTurnId');
        }
      } else if (!isNonEmptyId(payload.groupId, 128) || !isNonEmptyId(payload.turnId, 128)) {
        return invalidCollab('缺少有效的 groupId 或 turnId');
      }
      if (payload.runId !== undefined && !isNonEmptyId(payload.runId, 128)) {
        return invalidCollab('runId 无效', 'runId');
      }
      if (payload.action === 'confirm') {
        if (payload.confirm !== true) return invalidCollab('confirm 必须显式为 true', 'confirm');
        if (!isNonEmptyId(payload.patchId, 128)) return invalidCollab('缺少有效的 patchId', 'patchId');
        if (typeof payload.sha256 !== 'string' || !SHA256_PATTERN.test(payload.sha256)) {
          return invalidCollab('sha256 须为 64 位小写十六进制摘要', 'sha256');
        }
      }
      break;
    }
    case 'workbenchUpdate': {
      if (typeof payload.action !== 'string' || !UPDATE_ACTIONS.has(payload.action)) {
        return invalidCollab('workbenchUpdate 仅支持 checkUpdate/installUpdate/readUiChunk/reload', 'action');
      }
      if (payload.forceWhileBusy !== undefined && typeof payload.forceWhileBusy !== 'boolean') {
        return invalidCollab('forceWhileBusy 必须为布尔值', 'forceWhileBusy');
      }
      if (payload.chunkIndex !== undefined && !isIntInRange(payload.chunkIndex, 0, 10000)) {
        return invalidCollab('chunkIndex 需在 0..10000', 'chunkIndex');
      }
      if (payload.bundle !== undefined && !isPlainObject(payload.bundle)) {
        return invalidCollab('bundle 必须为对象', 'bundle');
      }
      if (payload.manifest !== undefined && !isPlainObject(payload.manifest)) {
        return invalidCollab('manifest 必须为对象', 'manifest');
      }
      break;
    }
  }

  return {
    ok: true,
    op: collabOp,
    udsOp: COLLAB_OP_MAP[collabOp],
    body: payload,
    ...(intentId ? { intentId } : {}),
    useStop: STOP_COLLAB_OPS.has(collabOp),
    mutating: isMutatingCollabOp(collabOp, payload),
  };
}

export function normalizeReviewResponse(response: UdsV2Response): ReviewReply {
  if (response.ok !== true) {
    return {
      ok: false,
      ...(response.requestId ? { requestId: response.requestId } : {}),
      code: typeof response.code === 'string' && response.code ? response.code : 'REVIEW_ERROR',
      error: typeof response.error === 'string' && response.error ? response.error : '审阅请求失败',
      ...(response.fields ? { fields: response.fields } : {}),
    };
  }
  const keys = Object.keys(response);
  const hasOnlyEnvelopeData =
    'data' in response &&
    response.data !== undefined &&
    keys.every((k) => k === 'ok' || k === 'requestId' || k === 'data');
  if (hasOnlyEnvelopeData) {
    return {
      ok: true,
      ...(response.requestId ? { requestId: response.requestId } : {}),
      data: response.data as Record<string, unknown>,
    };
  }
  const { ok: _ok, requestId, ...rest } = response;
  return {
    ok: true,
    ...(requestId ? { requestId } : {}),
    data: rest,
  };
}
const binaries = {
  pi: 'pi',
  cursor: 'cursor-agent',
  codex: 'codex',
  claude: 'claude',
  opencode: 'opencode',
  antigravity: 'agy',
  dsh: 'dsh',
};
const searchPath = () => [
  ...new Set(
    [
      path.join(homedir(), '.opencode/bin'),
      path.join(homedir(), '.local/bin'),
      path.join(homedir(), '.local/share/fnm/aliases/default/bin'),
      path.join(homedir(), '.volta/bin'),
      path.join(homedir(), '.npm-global/bin'),
      path.join(homedir(), '.bun/bin'),
      path.join(homedir(), '.cargo/bin'),
      '/Applications/OpenCode.app/Contents/Resources',
      ...(process.env.PATH || '').split(path.delimiter),
      '/opt/homebrew/bin',
      '/usr/local/bin',
      '/usr/bin',
      '/bin',
    ].filter((p) => path.isAbsolute(p))
  ),
];
export const packageSmoke =
  process.env.AIONUI_E2E_TEST === '1' && process.argv.includes('--swarm-package-smoke') && app.isPackaged;

const resolveLocalBinary = (agent: LocalAgent): string | null => {
  // This packaged check only exercises the bundled services, never the developer's CLI accounts.
  if (packageSmoke) return null;
  if (agent === 'dsh') return officialDshCli() ?? null;
  const name = binaries[agent];
  for (const dir of searchPath()) {
    try {
      const file = path.join(dir, name);
      accessSync(file, constants.X_OK);
      if (statSync(file).isFile()) return file;
    } catch {
      // continue searching
    }
  }
  return null;
};
const installed = () => (Object.keys(binaries) as LocalAgent[]).filter((key) => resolveLocalBinary(key) !== null);

type DaemonHandle = {
  child: ChildProcessWithoutNullStreams;
  root: string;
  sockDir: string;
  secret: Buffer;
  ready: Promise<void>;
  closed: boolean;
};
let worker: DaemonHandle | undefined;
let inFlightCount = 0;
let stopInFlightCount = 0;
let navigationEpoch = 0;
let unbindWindow: (() => void) | undefined;
const grants = new Map<string, { path: string; dev: bigint; ino: bigint; expires: number }>();
const failed = (error: string): Reply => ({ ok: false, error });
const disconnected = () => failed('协作服务已断开，请重新读取会话确认结果。未自动重发。');
let mainWindow: BrowserWindow | undefined;
let source = '';

function trusted(event: IpcMainInvokeEvent | Electron.IpcMainEvent): boolean {
  if (!mainWindow || mainWindow.isDestroyed() || mainWindow.webContents.isDestroyed()) return false;
  const frame = event.senderFrame;
  return (
    source.startsWith('file://') &&
    event.sender === mainWindow.webContents &&
    !!frame &&
    frame === event.sender.mainFrame &&
    frame.url.startsWith('file://') &&
    frame.url.split('#')[0] === source
  );
}

function canSendToMainWindow(epoch?: number): boolean {
  if (!mainWindow || mainWindow.isDestroyed() || mainWindow.webContents.isDestroyed()) return false;
  if (epoch !== undefined && epoch !== navigationEpoch) return false;
  const url = mainWindow.webContents.getURL();
  return source.startsWith('file://') && url.startsWith('file://') && url.split('#')[0] === source;
}

const bundlePath = () =>
  path.join(app.isPackaged ? process.resourcesPath : path.join(app.getAppPath(), 'resources'), 'swarm');
const cliEnvironment = () => ({ ...process.env, HOME: homedir(), PATH: searchPath().join(path.delimiter) });
const isolatedCommandsEnvironment = (dataDir: string): NodeJS.ProcessEnv => {
  const env: NodeJS.ProcessEnv = {
    HOME: homedir(),
    USER: process.env.USER || '',
    LOGNAME: process.env.LOGNAME || '',
    LANG: process.env.LANG || 'en_US.UTF-8',
    LC_ALL: process.env.LC_ALL || 'en_US.UTF-8',
    LC_CTYPE: process.env.LC_CTYPE || 'UTF-8',
    TZ: process.env.TZ || '',
    TMPDIR: process.env.TMPDIR || tmpdir(),
    PATH: searchPath().join(path.delimiter),
    ELECTRON_RUN_AS_NODE: '1',
    SWARM_DATA_DIR: dataDir,
  };
  for (const key of [
    'DSH_HOME',
    'PI_CODING_AGENT_DIR',
    'PI_CODING_AGENT_SESSION_DIR',
    'CODEX_HOME',
    'CLAUDE_CONFIG_DIR',
    'CURSOR_CONFIG_DIR',
    'OPENCODE_DB',
  ]) {
    if (process.env[key]) env[key] = process.env[key];
  }
  return env;
};
const catalogRequests = new Map<string, Promise<unknown>>();
const commandRequests = new Map<string, Promise<SlashCommandCatalog>>();
const healthRequests = new Map<LocalAgent, Promise<AgentHealthResult>>();
const execFileAsync = promisify(execFile);

async function probeOneAgentHealth(agent: LocalAgent): Promise<AgentHealthResult> {
  const existing = healthRequests.get(agent);
  if (existing) return existing;
  const binaryPath = resolveLocalBinary(agent);
  if (!binaryPath) {
    return {
      agent,
      installed: false,
      authenticated: false,
      authDetail: `未检测到 ${binaries[agent]} 可执行文件`,
    };
  }
  const dir = privateDataDir();
  const op = execFileAsync(process.execPath, [path.join(bundlePath(), 'worker.mjs'), '--health', agent], {
    cwd: dir,
    env: {
      ...isolatedCommandsEnvironment(dir),
      ...(agent === 'dsh' && {
        SWARM_DSH_CREDENTIALS: process.env.DEEPSEEK_API_KEY?.trim() ? 'launch' : process.env.SWARM_DSH_CREDENTIALS,
      }),
    },
    timeout: 12_000,
    maxBuffer: 512 * 1024,
  })
    .then(({ stdout }): AgentHealthResult => {
      const reply = JSON.parse(stdout) as { ok?: boolean; health?: Partial<AgentHealthResult>; error?: string };
      if (reply.ok !== true || !reply.health) {
        return {
          agent,
          installed: true,
          binaryPath,
          authenticated: false,
          authDetail: reply.error || '健康检测返回异常',
        };
      }
      return {
        agent,
        installed: Boolean(reply.health.installed ?? true),
        authenticated: Boolean(reply.health.authenticated),
        binaryPath: typeof reply.health.binaryPath === 'string' ? reply.health.binaryPath : binaryPath,
        ...(typeof reply.health.version === 'string' ? { version: reply.health.version } : {}),
        ...(typeof reply.health.authDetail === 'string' ? { authDetail: reply.health.authDetail } : {}),
      };
    })
    .catch(
      (err): AgentHealthResult => ({
        agent,
        installed: true,
        binaryPath,
        authenticated: false,
        authDetail:
          err instanceof Error && /timed out|ETIMEDOUT/i.test(err.message)
            ? '检测超时（已隔离跳过）'
            : '连通性探测失败',
      })
    )
    .finally(() => {
      if (healthRequests.get(agent) === op) healthRequests.delete(agent);
    });
  healthRequests.set(agent, op);
  return op;
}

async function probeAllAgentsHealth(): Promise<AgentHealthResult[]> {
  return Promise.all(LOCAL_AGENTS.map((agent) => probeOneAgentHealth(agent)));
}

// Version feeds and the hardened upgrade live in the Rust core (`swarmbot tools`); one call at a time.
const toolsFailed = (error: string): ToolUpdatesResult => ({ ok: false, error });
let toolsBusy = false;
async function runToolsCli(args: string[], timeout: number): Promise<ToolUpdatesResult> {
  if (toolsBusy) return toolsFailed('正在检查或升级本机工具，请稍后再试。');
  toolsBusy = true;
  try {
    const dir = privateDataDir();
    const { stdout } = await execFileAsync(path.join(bundlePath(), 'swarmbot'), ['tools', ...args], {
      cwd: dir,
      env: isolatedCommandsEnvironment(dir),
      timeout,
      maxBuffer: 256 * 1024,
    });
    const reply = JSON.parse(stdout) as ToolUpdatesResult;
    return reply.ok === true && Array.isArray(reply.tools) ? reply : toolsFailed('版本检查返回异常');
  } catch (err) {
    const timedOut = (err as { killed?: boolean }).killed === true;
    const upgrading = args[0] === 'upgrade';
    return toolsFailed(
      timedOut
        ? upgrading
          ? '升级超时，请稍后重新检测确认实际版本'
          : '检查超时，稍后会自动重试'
        : upgrading
          ? '升级失败，请重新检测确认实际版本'
          : '版本检查失败'
    );
  } finally {
    toolsBusy = false;
  }
}

function validateCommandsCwd(rawCwd: unknown, dataDir: string): string | undefined {
  if (rawCwd === undefined) return undefined;
  if (
    typeof rawCwd !== 'string' ||
    !rawCwd.trim() ||
    rawCwd.length > 1024 ||
    hasControlChars(rawCwd) ||
    !path.isAbsolute(rawCwd)
  ) {
    throw new Error('无效工作目录');
  }
  const normalized = path.resolve(rawCwd);
  const home = homedir();
  const forbiddenPrefixes = [
    dataDir,
    path.join(home, '.aionui'),
    path.join(home, '.aionui-config'),
    path.join(home, '.gemini', 'config', 'plugins', 'zerogrok'),
    path.join(home, '.gemini', 'antigravity', 'plugin_data', 'zerogrok'),
  ];
  for (const prefix of forbiddenPrefixes) {
    if (normalized === prefix || normalized.startsWith(prefix + path.sep)) {
      throw new Error('禁止扫描受保护的宿主目录');
    }
  }
  let stat;
  try {
    stat = lstatSync(normalized);
  } catch {
    throw new Error('无法访问工作目录');
  }
  if (stat.isSymbolicLink() || !stat.isDirectory()) {
    throw new Error('工作目录必须为非符号链接目录');
  }
  return normalized;
}

function consumeDirectoryGrant(
  ref: string
): { ok: true; workspace: string; workspaceIdentity: string } | { ok: false; error: string } {
  const grant = grants.get(ref);
  grants.delete(ref);
  if (!grant || grant.expires < Date.now()) {
    return { ok: false, error: '请重新选择工作区' };
  }
  try {
    const stat = lstatSync(grant.path, { bigint: true });
    if (!stat.isDirectory() || stat.ino !== grant.ino || stat.dev !== grant.dev) {
      return { ok: false, error: '工作区已变化，请重新选择' };
    }
  } catch {
    return { ok: false, error: '无法访问所选工作区' };
  }
  return {
    ok: true,
    workspace: grant.path,
    workspaceIdentity: `${grant.dev}:${grant.ino}`,
  };
}

function peekDirectoryGrant(
  ref: string
): { ok: true; workspace: string; workspaceIdentity: string } | { ok: false; error: string } {
  const grant = grants.get(ref);
  if (!grant || grant.expires < Date.now()) {
    grants.delete(ref);
    return { ok: false, error: '请重新选择工作区' };
  }
  try {
    const stat = lstatSync(grant.path, { bigint: true });
    if (stat.isSymbolicLink() || !stat.isDirectory() || stat.ino !== grant.ino || stat.dev !== grant.dev) {
      grants.delete(ref);
      return { ok: false, error: '工作区已变化，请重新选择' };
    }
  } catch {
    grants.delete(ref);
    return { ok: false, error: '无法访问所选工作区' };
  }
  return {
    ok: true,
    workspace: grant.path,
    workspaceIdentity: `${grant.dev}:${grant.ino}`,
  };
}

function socketDirFor(root: string): string {
  const realRoot = existsSync(root) ? realpathSync(root) : path.resolve(root);
  if (Buffer.byteLength(path.join(realRoot, 'runtime.sock')) <= 96) {
    return realRoot;
  }
  const hex16 = createHash('sha256').update(realRoot).digest('hex').slice(0, 16);
  return `/tmp/swarmbot-s-${process.getuid?.() ?? 0}-${hex16}`;
}

function privateDataDir() {
  const root = path.join(app.getPath('userData'), 'collaboration');
  mkdirSync(root, { recursive: true, mode: 0o700 });
  const info = lstatSync(root);
  if (!info.isDirectory() || info.mode & 0o077 || info.uid !== process.getuid?.())
    throw new Error('Unsafe collaboration folder');
  return root;
}

function watchDirtyLoop(handle: DaemonHandle) {
  let seq = 0;
  const poll = async () => {
    while (worker === handle && !handle.closed) {
      try {
        const res = await callUdsV2({
          socketPath: path.join(handle.sockDir, 'runtime.sock'),
          secret: handle.secret,
          role: 'runtime',
          op: 'WaitWorkbenchDirty',
          body: { seq },
          timeoutMs: 5_000,
        });
        if (worker !== handle || handle.closed) break;
        if (res.ok && typeof res.seq === 'number') {
          const changed = res.dirty === true && res.seq !== seq;
          seq = res.seq;
          if (changed && canSendToMainWindow()) {
            mainWindow!.webContents.send('swarm:changed', 'state');
          }
        }
      } catch {
        if (worker !== handle || handle.closed) break;
        await new Promise((r) => setTimeout(r, 250));
      }
    }
  };
  void handle.ready.then(
    () => poll(),
    () => {}
  );
}

function connect(): DaemonHandle {
  if (worker && !worker.closed) return worker;
  const root = privateDataDir();
  const sockDir = socketDirFor(root);
  const bundle = bundlePath();
  const secret = randomBytes(32);
  const port = (globalThis as typeof globalThis & { __backendPort?: number }).__backendPort;
  const child = spawn(
    path.join(bundle, 'swarmbot'),
    [
      'daemon',
      '--data-dir',
      root,
      '--v2-handshake-fd',
      '3',
      '--parent-pid',
      String(process.pid),
      '--node',
      process.execPath,
      '--worker',
      path.join(bundle, 'worker.mjs'),
    ],
    {
      cwd: root,
      stdio: ['ignore', 'pipe', 'pipe', 'pipe'],
      env: { ...cliEnvironment(), SWARM_PROVIDER_PORT: String(port ?? '') },
    }
  ) as ChildProcessWithoutNullStreams;

  const secretPipe = child.stdio[3] as Writable | null;
  if (!secretPipe) {
    child.kill('SIGKILL');
    throw new Error('Missing v2 handshake pipe');
  }
  secretPipe.on('error', () => {});
  secretPipe.end(secret);

  let markReady!: () => void;
  let markFailed!: (err: Error) => void;
  const ready = new Promise<void>((resolve, reject) => {
    markReady = resolve;
    markFailed = reject;
  });
  const readyTimer = setTimeout(() => {
    if (existsSync(path.join(sockDir, 'runtime.sock')) && existsSync(path.join(sockDir, 'stop.sock'))) {
      markReady();
    } else {
      markFailed(new Error('协作服务启动超时'));
    }
  }, 5_000);

  const handle: DaemonHandle = { child, root, sockDir, secret, ready, closed: false };
  worker = handle;
  let stderrTail = '';
  const fail = () => {
    if (worker !== handle || handle.closed) return;
    handle.closed = true;
    clearTimeout(readyTimer);
    markFailed(new Error(stderrTail.includes('WRITER_LOCK_HELD') ? 'WRITER_LOCK_HELD' : '协作服务已断开'));
    worker = undefined;
    if (canSendToMainWindow()) mainWindow!.webContents.send('swarm:changed', 'offline');
  };
  child.on('error', fail);
  child.once('close', fail);
  child.stderr.on('data', (chunk) => {
    stderrTail = (stderrTail + String(chunk)).slice(-512);
  });
  const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
  lines.on('line', (line) => {
    if (worker !== handle || handle.closed) return;
    if (line.startsWith('DAEMON_READY ')) {
      clearTimeout(readyTimer);
      markReady();
    }
  });
  watchDirtyLoop(handle);
  return handle;
}

async function readCommands(event: IpcMainInvokeEvent, agent: unknown, cwdArg?: unknown) {
  if (!trusted(event)) throw new Error('仅限主窗口');
  if (packageSmoke) throw new Error('Local CLI discovery disabled during packaged startup check');
  if (typeof agent !== 'string' || !COMMANDS_AGENTS.has(agent)) {
    throw new Error('不支持该工具');
  }
  const epoch = navigationEpoch;
  const dir = privateDataDir();
  const cwd = validateCommandsCwd(cwdArg, dir);
  const cacheKey = `${agent}::${cwd ?? ''}`;
  const existing = commandRequests.get(cacheKey);
  if (existing) return existing;
  const args = [path.join(bundlePath(), 'worker.mjs'), '--commands', agent, ...(cwd ? [cwd] : [])];
  const result = execFileAsync(process.execPath, args, {
    cwd: dir,
    env: isolatedCommandsEnvironment(dir),
    timeout: 15_000,
    maxBuffer: 1024 * 1024,
  })
    .then(({ stdout }) => {
      if (epoch !== navigationEpoch || !trusted(event)) {
        throw new Error('窗口已导航，旧命令目录请求已丢弃');
      }
      const reply = JSON.parse(stdout) as { ok?: boolean; commands?: SlashCommandCatalog; error?: string };
      if (reply.ok !== true || reply.commands?.agent !== agent) {
        throw new Error(reply.error || '无法读取工具命令目录');
      }
      return reply.commands;
    })
    .catch((err) => {
      if (
        err instanceof Error &&
        (err.message.includes('窗口已导航') || err.message.includes('无法读取工具命令目录'))
      ) {
        throw err;
      }
      throw new Error('无法读取工具斜杠命令目录');
    })
    .finally(() => {
      if (commandRequests.get(cacheKey) === result) commandRequests.delete(cacheKey);
    });
  commandRequests.set(cacheKey, result);
  return result;
}

function invalidateWindowSession(killDelayMs = TERMINAL_SIGKILL_DELAY_MS) {
  navigationEpoch += 1;
  grants.clear();
  commandRequests.clear();
  healthRequests.clear();
  cancelActiveBrowserLogin();
  stopAllTerminals(killDelayMs);
}

/** Only the packaged main frame can reach the private Rust process. No renderer supplied paths. */
export function bindSwarm(win: BrowserWindow, html: string, onWorkbenchReady?: (valid: boolean) => void) {
  let receivedSnapshot = false;
  unbindWindow?.();
  unbindWindow = undefined;
  invalidateWindowSession();
  mainWindow = win;
  source = pathToFileURL(html).href;

  const onNavigate = (_event: unknown, _url: string, inPlace: boolean, isMain: boolean) => {
    if (isMain && !inPlace) invalidateWindowSession();
  };
  const onGone = () => invalidateWindowSession();
  const onClosed = () => invalidateWindowSession();
  win.once('closed', onClosed);
  win.webContents.on('did-start-navigation', onNavigate);
  win.webContents.on('render-process-gone', onGone);
  unbindWindow = () => {
    if (!win.isDestroyed()) {
      win.removeListener('closed', onClosed);
      if (!win.webContents.isDestroyed()) {
        win.webContents.removeListener('did-start-navigation', onNavigate);
        win.webContents.removeListener('render-process-gone', onGone);
      }
    }
  };

  for (const name of [
    'swarm:request',
    'swarm:review',
    'swarm:collab',
    'swarm:commands',
    'swarm:health',
    'swarm:agentAuth',
    'swarm:agentInfo',
    'swarm:toolUpdates',
    'swarm:upgradeTool',
    'swarm:choose',
    'swarm:tools',
    'swarm:catalog',
    'swarm:scan',
    'swarm:finder',
    'swarm:gitSummary',
    'swarm:openEditor',
    'swarm:openShell',
    'swarm:open',
    'swarm:search',
    'swarm:input',
  ])
    ipcMain.removeHandler(name);
  bindInbox(win);
  ipcMain.handle('swarm:tools', (event) => (trusted(event) ? installed() : []));
  ipcMain.handle('swarm:health', async (event, agentArg?: unknown): Promise<AgentHealthResult[]> => {
    if (!trusted(event)) throw new Error('仅限主窗口');
    if (agentArg !== undefined) {
      if (!isLocalAgent(agentArg)) throw new Error('不支持该工具');
      return [await probeOneAgentHealth(agentArg)];
    }
    return probeAllAgentsHealth();
  });
  ipcMain.handle(
    'swarm:agentAuth',
    async (event, agentArg: unknown, rawAction: unknown): Promise<AgentAuthActionResult> => {
      if (!trusted(event)) return { ok: false, error: '仅限主窗口' };
      if (!isLocalAgent(agentArg)) return { ok: false, error: '不支持该工具' };
      if (!isPlainObject(rawAction) || typeof rawAction.action !== 'string') {
        return { ok: false, error: '无效的认证操作' };
      }
      const agent = agentArg;
      const req = rawAction as AgentAuthAction;
      const env = cliEnvironment();
      try {
        if (req.action === 'status') {
          const health = await probeOneAgentHealth(agent);
          return { ok: true, status: buildAgentAuthStatus(health, homedir(), env) };
        }
        if ((req.action === 'cancelBrowserLogin' || req.action === 'startBrowserLogin') && !isNonEmptyId(req.loginId, 64)) {
          return { ok: false, error: '缺少登录请求标识' };
        }
        if (req.action === 'cancelBrowserLogin') {
          cancelActiveBrowserLogin(agent, req.loginId);
          const health = await probeOneAgentHealth(agent);
          return { ok: true, status: buildAgentAuthStatus(health, homedir(), env), loginRunning: false };
        }
        if (agent === 'dsh') return { ok: false, error: '请在 DSH headless 配置中管理凭据' };
        if (req.action === 'saveApiKey') {
          if (typeof req.apiKey !== 'string') return { ok: false, error: '缺少 API Key' };
          if (agent === 'pi') {
            if (typeof req.provider !== 'string' || !req.provider.trim()) {
              return { ok: false, error: '请选择或输入 Provider' };
            }
            savePiApiKey(req.provider, req.apiKey, homedir(), env);
          } else if (agent === 'codex') {
            const bin = resolveLocalBinary('codex');
            if (!bin) return { ok: false, error: '本机未安装 codex CLI' };
            await runCodexApiKeyLogin(bin, req.apiKey, env);
          } else {
            return { ok: false, error: `${agent} 不支持直接写入 API Key，请使用浏览器登录` };
          }
          catalogRequests.delete(agent);
          healthRequests.delete(agent);
          const health = await probeOneAgentHealth(agent);
          return { ok: true, status: buildAgentAuthStatus(health, homedir(), env), message: '凭据已保存并刷新状态' };
        }
        if (req.action === 'logout') {
          let message = '已退出登录';
          if (agent === 'pi') {
            if (typeof req.provider !== 'string' || !req.provider.trim()) {
              return { ok: false, error: '请指定要退出登录的 Provider' };
            }
            const removed = removePiAuthProvider(req.provider, homedir(), env);
            message = removed ? `已移除 ${req.provider} 凭据` : `未找到 ${req.provider} 的已存凭据`;
          } else {
            const bin = resolveLocalBinary(agent);
            if (!bin) return { ok: false, error: `本机未安装 ${agent} CLI` };
            const out = await runCliLogout(agent, bin, env);
            if (out) message = out.slice(0, 240);
          }
          catalogRequests.delete(agent);
          healthRequests.delete(agent);
          const health = await probeOneAgentHealth(agent);
          return { ok: true, status: buildAgentAuthStatus(health, homedir(), env), message };
        }
        if (req.action === 'startBrowserLogin') {
          if (agent === 'pi') {
            return { ok: false, error: 'Pi 请在上方选择 Provider 录入 API Key，或使用 OAuth 引导完成订阅授权' };
          }
          const bin = resolveLocalBinary(agent);
          if (!bin) return { ok: false, error: `本机未安装 ${agent} CLI` };
          const started = await startCliBrowserLogin(agent, bin, env, req.loginId);
          healthRequests.delete(agent);
          const health = await probeOneAgentHealth(agent);
          return {
            ok: true,
            status: buildAgentAuthStatus(health, homedir(), env),
            message: started.message,
            loginUrl: started.loginUrl,
            deviceCode: started.deviceCode,
            loginRunning: started.loginRunning,
          };
        }
        return { ok: false, error: '不支持的认证操作' };
      } catch (err) {
        return { ok: false, error: err instanceof Error ? err.message : String(err) };
      }
    }
  );
  ipcMain.handle('swarm:toolUpdates', async (event): Promise<ToolUpdatesResult> => {
    if (!trusted(event)) return toolsFailed('仅限主窗口');
    return runToolsCli(['check'], 60_000);
  });
  ipcMain.handle('swarm:upgradeTool', async (event, agentArg: unknown): Promise<ToolUpdatesResult> => {
    if (!trusted(event)) return toolsFailed('仅限主窗口');
    if (!isLocalAgent(agentArg) || agentArg === 'dsh') return toolsFailed('不支持该工具');
    const result = await runToolsCli(['upgrade', agentArg], 15 * 60_000);
    catalogRequests.delete(agentArg);
    healthRequests.delete(agentArg);
    return result;
  });
  ipcMain.handle('swarm:agentInfo', async (event, agentArg: unknown, commandArg: unknown): Promise<AgentInfoResult> => {
    if (!trusted(event)) return { ok: false, error: '仅限主窗口' };
    if (!isLocalAgent(agentArg)) return { ok: false, error: '不支持该工具' };
    if (commandArg !== 'status' && commandArg !== 'usage' && commandArg !== 'changelog') {
      return { ok: false, error: '不支持该查询命令' };
    }
    const cmd = commandArg as AgentInfoCommand;
    if (agentArg === 'pi' && cmd === 'status') {
      const health = await probeOneAgentHealth('pi');
      return {
        ok: true,
        title: 'Pi · /status',
        content: [
          `已安装: ${health.installed ? '是' : '否'}`,
          health.version ? `版本: ${health.version}` : '',
          health.binaryPath ? `路径: ${health.binaryPath}` : '',
          `认证状态: ${health.authenticated ? '已连接' : '未认证'}`,
          health.authDetail ? `详情: ${health.authDetail}` : '',
        ]
          .filter(Boolean)
          .join('\n'),
      };
    }
    const bin = resolveLocalBinary(agentArg);
    if (!bin) return { ok: false, error: `本机未安装 ${agentArg} CLI` };
    return runAgentInfoCommand(agentArg, cmd, bin, cliEnvironment());
  });
  ipcMain.handle('swarm:commands', readCommands);
  ipcMain.handle('swarm:catalog', (event, agent: unknown) => {
    if (!trusted(event) || !isLocalAgent(agent) || !installed().includes(agent)) throw new Error('本机未检测到该工具');
    const existing = catalogRequests.get(agent);
    if (existing) return existing;
    const dir = privateDataDir();
    const env: NodeJS.ProcessEnv = { ...cliEnvironment(), ELECTRON_RUN_AS_NODE: '1', SWARM_DATA_DIR: dir };
    delete env.NODE_OPTIONS;
    delete env.NODE_PATH;
    if (agent === 'dsh' && env.DEEPSEEK_API_KEY?.trim()) env.SWARM_DSH_CREDENTIALS = 'launch';
    delete env.DEEPSEEK_API_KEY;
    const result = execFileAsync(process.execPath, [path.join(bundlePath(), 'worker.mjs'), '--options', agent], {
      cwd: dir,
      env,
      timeout: 25_000,
      maxBuffer: 1024 * 1024,
    })
      .then(({ stdout }) => {
        const reply = JSON.parse(stdout);
        if (reply.ok !== true || reply.catalog?.agent !== agent) throw new Error('模型目录不可用');
        return reply.catalog;
      })
      .catch(() => {
        throw new Error('无法读取工具模型目录，请检查本机配置和登录。');
      })
      .finally(() => {
        if (catalogRequests.get(agent) === result) catalogRequests.delete(agent);
      });
    catalogRequests.set(agent, result);
    return result;
  });
  ipcMain.handle('swarm:choose', async (event) => {
    if (!trusted(event)) return null;
    const epoch = navigationEpoch;
    const result = await dialog.showOpenDialog(win, { properties: ['openDirectory'] });
    if (epoch !== navigationEpoch || !trusted(event) || result.canceled || !result.filePaths[0]) return null;
    const folder = realpathSync(result.filePaths[0]);
    const { dev, ino } = statSync(folder, { bigint: true });
    const ref = randomUUID();
    for (const [id, g] of grants) if (g.expires < Date.now()) grants.delete(id);
    grants.set(ref, { path: folder, dev, ino, expires: Date.now() + 600000 });
    return { ref, label: folder };
  });
  ipcMain.handle(
    'swarm:review',
    async (event, op: unknown, body: unknown, intentIdArg?: unknown): Promise<ReviewReply> => {
      if (!trusted(event)) {
        return { ok: false, code: 'DENIED', error: '当前来源不可用' };
      }
      const epoch = navigationEpoch;
      const validated = validateReviewRequest(op, body, intentIdArg);
      if (validated.ok === false) return validated;
      const reply = await dispatchUdsV2(validated);
      if (epoch !== navigationEpoch || !trusted(event)) {
        return { ok: false, code: 'CANCELLED', error: '窗口已导航，旧请求结果已丢弃' };
      }
      return reply;
    }
  );
  ipcMain.handle(
    'swarm:collab',
    async (event, op: unknown, body: unknown, intentIdArg?: unknown): Promise<CollabReply> => {
      if (!trusted(event)) {
        return { ok: false, code: 'DENIED', error: '当前来源不可用' };
      }
      const epoch = navigationEpoch;
      const validated = validateCollabRequest(op, body, intentIdArg);
      if (validated.ok === false) return validated;

      const payload = { ...validated.body };
      if (DIRECTORY_GRANT_COLLAB_OPS.has(validated.op) && 'directory' in payload) {
        const granted = consumeDirectoryGrant(String(payload.directory));
        if (granted.ok === false) {
          return { ok: false, code: 'POLICY_REVOKED', error: granted.error };
        }
        delete payload.directory;
        payload.workspace = granted.workspace;
        if (validated.op === 'enterCollaboration') {
          payload.workspaceIdentity = granted.workspaceIdentity;
        }
      }

      if (validated.op === 'workbenchOnboarding' && payload.action === 'detect') {
        payload.probes = await probeAllAgentsHealth();
      }

      const reply = await dispatchUdsV2({ ...validated, body: payload });
      if (epoch !== navigationEpoch || !trusted(event)) {
        return { ok: false, code: 'CANCELLED', error: '窗口已导航，旧请求结果已丢弃' };
      }
      // The renderer requests onboarding status in a React effect after it commits the initial snapshot.
      if (onWorkbenchReady && validated.op === 'workbenchOnboarding' && payload.action === 'status') {
        const onboarding = reply.ok && reply.data?.onboarding;
        onWorkbenchReady(
          receivedSnapshot && new URL(win.webContents.getURL()).hash === '#/workbench' &&
          isPlainObject(onboarding) && typeof onboarding.firstRunPending === 'boolean'
        );
      }
      return reply;
    }
  );
  ipcMain.handle('swarm:request', async (event, op: unknown, body: Record<string, unknown>) => {
    if (
      !trusted(event) ||
      typeof op !== 'string' ||
      !OPS.has(op) ||
      !body ||
      typeof body !== 'object' ||
      Array.isArray(body) ||
      'workspace' in body ||
      'workspaceIdentity' in body
    )
      return failed('请求不受支持');
    const epoch = navigationEpoch;
    const useStop = op === 'stop';
    if (useStop ? stopInFlightCount >= MAX_STOP_IN_FLIGHT : inFlightCount >= MAX_IN_FLIGHT) {
      return failed('操作过多，请稍后重试');
    }
    const payload: Record<string, unknown> = { ...body };
    if ((op === 'createSession' || op === 'addProject') && 'directory' in payload) {
      const granted = consumeDirectoryGrant(String(payload.directory));
      if (granted.ok === false) return failed(granted.error);
      delete payload.directory;
      payload.workspace = granted.workspace;
      payload.workspaceIdentity = granted.workspaceIdentity;
    }
    if ((op === 'send' || op === 'stop') && hasLockingSessionTerminal(String(payload.id)))
      return failed('请先退出原生工具');
    if (
      op === 'updateSessions' &&
      ['hide', 'archive', 'delete'].includes(String(body.action)) &&
      Array.isArray(payload.ids) &&
      payload.ids.some((id) => hasSessionTerminal(String(id)))
    )
      return failed('请先结束相关会话的终端或原生工具');
    if (op === 'removeProject' && opening.size) {
      const targetProjectId = String(payload.id);
      if (hasOpeningSessionTerminal(targetProjectId)) return failed('该项目正在启动终端');
      const current = await snapshot();
      if (epoch !== navigationEpoch || !trusted(event)) return failed('主窗口已变化');
      if (
        current.sessions.some((s) => {
          if (!hasOpeningSessionTerminal(s.id)) return false;
          const grpProj =
            s.projectId ||
            (s.kind === 'group' ? current.groups.find((g) => g.id === s.targetId)?.projectId : undefined);
          return grpProj === targetProjectId;
        })
      )
        return failed('该项目正在启动终端或原生工具');
    }
    if (op === 'removeProject' && hasProjectTerminal(String(payload.id)))
      return failed('请先结束项目内的终端或原生工具');
    const reply = await ask(op, payload);
    if (onWorkbenchReady && op === 'snapshot' && epoch === navigationEpoch && trusted(event)) {
      const data = reply.ok && reply.data;
      receivedSnapshot = Boolean(data && [data.sessions, data.bots, data.groups, data.projects].every(Array.isArray));
      if (!receivedSnapshot) onWorkbenchReady(false);
    }
    return reply;
  });
}

async function dispatchUdsV2(validated: {
  attachmentData?: Uint8Array;
  udsOp: string;
  body: Record<string, unknown>;
  intentId?: string;
  useStop: boolean;
  mutating: boolean;
}): Promise<ReviewReply> {
  if (validated.useStop ? stopInFlightCount >= MAX_STOP_IN_FLIGHT : inFlightCount >= MAX_IN_FLIGHT) {
    return { ok: false, code: 'BUSY', error: '操作过多，请稍后重试' };
  }
  const envelopeSize = Buffer.byteLength(
    JSON.stringify({
      v: 2,
      requestId: randomUUID(),
      op: validated.udsOp,
      body: validated.body,
      ...(validated.intentId ? { intentId: validated.intentId } : {}),
    })
  );
  if (envelopeSize > MAX_REQUEST_BYTES) {
    return { ok: false, code: 'TOO_LARGE', error: '内容超过单次请求限制' };
  }

  let handle: DaemonHandle;
  try {
    handle = connect();
    await handle.ready;
  } catch (err) {
    return {
      ok: false,
      code: 'UNAVAILABLE',
      error:
        err instanceof Error && err.message === 'WRITER_LOCK_HELD'
          ? '协作服务数据目录已被另一 SwarmBot 后台进程占用，请完全退出残留进程后重试'
          : '无法启动协作服务，请检查安装与数据目录权限',
    };
  }

  if (validated.useStop) stopInFlightCount += 1;
  else inFlightCount += 1;
  try {
    const response = await callUdsV2({
      socketPath: path.join(handle.sockDir, validated.useStop ? 'stop.sock' : 'runtime.sock'),
      secret: handle.secret,
      role: validated.useStop ? 'stop' : 'runtime',
      op: validated.udsOp,
      body: validated.body,
      attachmentData: validated.attachmentData,
      intentId: validated.intentId,
      timeoutMs: 15_000,
    });
    return normalizeReviewResponse(response);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (/frame length|max \d+/i.test(msg)) {
      return { ok: false, code: 'RESPONSE_TOO_LARGE', error: '响应超过单帧上限，请缩小查询范围或分段读取。' };
    }
    if (validated.mutating) {
      return {
        ok: false,
        code: 'OUTCOME_UNKNOWN',
        error: '协作服务已断开或超时，操作结果未知，请重新查询状态核对，未自动重发。',
      };
    }
    return { ok: false, code: 'UNAVAILABLE', error: '协作服务已断开，请重试读取。' };
  } finally {
    if (validated.useStop) stopInFlightCount -= 1;
    else inFlightCount -= 1;
  }
}

async function ask(op: string, body: Record<string, unknown>, allowInternal = false): Promise<Reply> {
  const useStop = op === 'stop';
  if (useStop ? stopInFlightCount >= MAX_STOP_IN_FLIGHT : inFlightCount >= MAX_IN_FLIGHT) {
    return failed('操作过多，请稍后重试');
  }
  const v2Op = OP_MAP[op] ?? (allowInternal ? INTERNAL_OPS[op] : undefined);
  if (!v2Op) return failed('未知协作操作');
  if ('attachmentBytes' in body) return failed('附件传输参数无效');
  body = { ...body, pagedGroups: true };
  const intentId = typeof body.intentId === 'string' ? body.intentId : undefined;
  const envelope = { v: 2, requestId: randomUUID(), op: v2Op, body, ...(intentId ? { intentId } : {}) };
  let attachmentData: Buffer | undefined;
  if (op === 'send' && body.attachments !== undefined) {
    if (!Array.isArray(body.attachments) || body.attachments.length > SWARM_MAX_ATTACHMENTS) {
      return failed(`最多添加 ${SWARM_MAX_ATTACHMENTS} 个附件`);
    }
    if (Buffer.byteLength(JSON.stringify(envelope)) > MAX_REQUEST_BYTES) {
      const bytes = Buffer.from(JSON.stringify(body.attachments));
      if (bytes.length > 512 * 1024) return failed('附件元数据超过上限');
      attachmentData = bytes;
      body.attachmentBytes = bytes.length;
      delete body.attachments;
    }
  }
  const envelopeSize = Buffer.byteLength(JSON.stringify(envelope));
  if (envelopeSize > MAX_REQUEST_BYTES) return failed('内容超过单次请求限制');

  let handle: DaemonHandle;
  try {
    handle = connect();
    await handle.ready;
  } catch (err) {
    return failed(
      err instanceof Error && err.message === 'WRITER_LOCK_HELD'
        ? '协作服务数据目录已被另一 SwarmBot 后台进程占用，请完全退出残留进程后重试'
        : '无法启动协作服务，请检查安装与数据目录权限'
    );
  }

  if (useStop) stopInFlightCount += 1;
  else inFlightCount += 1;
  try {
    const response = await callUdsV2({
      socketPath: path.join(handle.sockDir, useStop ? 'stop.sock' : 'runtime.sock'),
      secret: handle.secret,
      role: useStop ? 'stop' : 'runtime',
      op: v2Op,
      body,
      attachmentData,
      intentId,
      timeoutMs: 15_000,
    });
    if (response.ok !== true) {
      return failed(response.error || '协作请求失败');
    }
    if (op === 'searchHistory') {
      return { ok: true, data: { bots: [], groups: [], sessions: [], projects: [] }, matches: response.matches };
    }
    if (op === 'send' && response.accepted === true) return { ok: true, accepted: true };
    return {
      ok: true,
      data: response.data as State,
      ...(response.partial === true ? { partial: true } : {}),
      ...(response.createdId ? { createdId: response.createdId } : {}),
    };
  } catch {
    return disconnected();
  } finally {
    if (useStop) stopInFlightCount -= 1;
    else inFlightCount -= 1;
  }
}

async function snapshot(): Promise<State> {
  const r = await ask('snapshot', { includeDetails: true });
  if (r.ok === false) throw new Error(r.error);
  return r.data;
}
function checkFolder(folder: string, identity?: string) {
  const meta = lstatSync(folder, { bigint: true });
  if (!meta.isDirectory() || realpathSync(folder) !== folder || identity !== String(meta.dev) + ':' + String(meta.ino))
    throw new Error('目录已变更，请重新选择项目');
}
function privateSessionDirectory(id: string) {
  if (!/^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(id)) throw new Error('无效的会话标识');
  const folder = path.join(privateDataDir(), 'workspace-' + id);
  mkdirSync(folder, { recursive: true, mode: 0o700 });
  const meta = lstatSync(folder, { bigint: true });
  if (!meta.isDirectory() || meta.uid !== BigInt(process.getuid!()) || (meta.mode & BigInt(0o077)) !== BigInt(0)) {
    throw new Error('私有目录无效');
  }
  return { folder, identity: String(meta.dev) + ':' + String(meta.ino) };
}

async function project(id: string) {
  const p = (await snapshot()).projects.find((p) => p.id === id && !p.removed);
  if (!p) throw new Error('项目不存在或已移除');
  checkFolder(p.path, p.identity);
  return p;
}
const scanning = new Map<string, Promise<ScanResult[]>>();
async function scan(id: string) {
  const p = await project(id);
  const agents = installed();
  return new Promise<ScanResult[]>((resolve, reject) => {
    const processFile = path.join(app.getAppPath(), 'out/main/swarmHistory.js');
    const util = utilityProcess.fork(processFile, [], { stdio: 'ignore', serviceName: 'SwarmBot conversation reader' });
    const timer = setTimeout(() => {
      util.kill();
      reject(new Error('扫描超时，请检查历史目录权限后重试'));
    }, 120000);
    let finished = false,
      chain = Promise.resolve();
    const result: ScanResult[] = [];
    util.once('exit', () => {
      if (!finished) {
        clearTimeout(timer);
        reject(new Error('历史读取进程异常退出'));
      }
    });
    util.on('message', (event) => {
      if (event.finished) {
        finished = true;
        clearTimeout(timer);
        util.kill();
        void chain.then(() => resolve(result), reject);
        return;
      }
      if (!agents.includes(event.agent) || !Array.isArray(event.records)) return;
      chain = chain.then(async () => {
        let note: string | undefined = event.note;
        let count = 0;
        try {
          let idx = 0;
          while (idx < event.records.length) {
            checkFolder(p.path, p.identity);
            const batch: Array<Record<string, unknown>> = [];
            while (idx < event.records.length && batch.length < 20) {
              const candidate = { ...(event.records[idx] as Record<string, unknown>) };
              if (candidate.agent !== event.agent) throw new Error('来源与工具不符');
              // Keep each UDS v2 frame safely below the 64 KiB protocol cap.
              if (Array.isArray(candidate.messages)) {
                const msgs = [...candidate.messages];
                while (
                  msgs.length > 1 &&
                  Buffer.byteLength(JSON.stringify({ projectId: p.id, records: [candidate] })) > 48 * 1024
                ) {
                  msgs.shift();
                  candidate.messages = msgs;
                  candidate.partial = true;
                }
                if (
                  msgs.length === 1 &&
                  Buffer.byteLength(JSON.stringify({ projectId: p.id, records: [candidate] })) > 48 * 1024
                ) {
                  candidate.messages = [];
                  candidate.partial = true;
                }
              }
              if (Buffer.byteLength(JSON.stringify({ projectId: p.id, records: [candidate] })) > 56 * 1024) {
                idx += 1;
                note = note ?? '部分超长历史记录已跳过';
                continue;
              }
              const nextBatch = [...batch, candidate];
              if (
                batch.length > 0 &&
                Buffer.byteLength(JSON.stringify({ projectId: p.id, records: nextBatch })) > 48 * 1024
              ) {
                break;
              }
              batch.push(candidate);
              idx += 1;
            }
            const response = await ask('importHistory', { projectId: p.id, records: batch }, true);
            if (response.ok === false) throw new Error(response.error);
            count += batch.length;
          }
        } catch (e) {
          note = e instanceof Error ? e.message : '无法导入';
        }
        result.push({ agent: event.agent, count, note });
      });
    });
    util.postMessage({ root: p.path, agents });
  });
}

type OpeningTerminal = {
  id: string;
  slotKey: string;
  tabId?: string;
  epoch: number;
  sessionLock?: 'native' | 'tree';
  project?: string;
};

type RunningTerminal = {
  id: string;
  key: string;
  slotKey: string;
  tabId?: string;
  child: ChildProcessWithoutNullStreams;
  project?: string;
  epoch: number;
  closing: boolean;
  sessionLock?: 'native' | 'tree';
  killTimer?: ReturnType<typeof setTimeout>;
};

const opening = new Map<string, OpeningTerminal>();
const running = new Map<string, RunningTerminal>();

const terminalSlotKey = (id: string, tabId?: string) => `${id}:${tabId ?? 'default'}`;

function hasOpeningSessionTerminal(id: string): boolean {
  for (const entry of opening.values()) if (entry.id === id) return true;
  return false;
}

function hasSessionTerminal(id: string): boolean {
  if (hasOpeningSessionTerminal(id)) return true;
  for (const entry of running.values()) if (entry.id === id) return true;
  return false;
}

// Native tabs may coexist. A tree view uses the same history exclusively until its child exits.
function hasLockingSessionTerminal(id: string, openingNativeTab = false): boolean {
  const conflicts = (entry: OpeningTerminal | RunningTerminal) =>
    entry.id === id && (entry.sessionLock === 'tree' || (!openingNativeTab && entry.sessionLock === 'native'));
  return [...opening.values(), ...running.values()].some(conflicts);
}

function hasRunningSlot(slotKey: string): boolean {
  for (const entry of running.values()) if (!entry.closing && entry.slotKey === slotKey) return true;
  return false;
}

function countSessionTerminals(id: string): number {
  let count = 0;
  for (const entry of opening.values()) if (entry.id === id) count += 1;
  for (const entry of running.values()) if (!entry.closing && entry.id === id) count += 1;
  return count;
}

function countTotalTerminals(): number {
  let count = opening.size;
  for (const entry of running.values()) if (!entry.closing) count += 1;
  return count;
}

function hasProjectTerminal(projectId: string): boolean {
  for (const entry of opening.values()) if (entry.project === projectId) return true;
  for (const entry of running.values()) if (entry.project === projectId) return true;
  return false;
}

function clearTerminalKillTimer(entry: RunningTerminal) {
  if (entry.killTimer) {
    clearTimeout(entry.killTimer);
    entry.killTimer = undefined;
  }
}

function terminateTerminal(entry: RunningTerminal, killDelayMs = TERMINAL_SIGKILL_DELAY_MS) {
  if (!entry.closing) {
    entry.closing = true;
    try {
      entry.child.kill('SIGTERM');
    } catch {
      // Already exited.
    }
  }
  clearTerminalKillTimer(entry);
  entry.killTimer = setTimeout(() => {
    entry.killTimer = undefined;
    if (running.get(entry.key) === entry) {
      try {
        entry.child.kill('SIGKILL');
      } catch {
        // Already exited.
      }
    }
  }, killDelayMs);
  entry.killTimer.unref?.();
}

function stopAllTerminals(killDelayMs = TERMINAL_SIGKILL_DELAY_MS) {
  opening.clear();
  for (const entry of running.values()) {
    terminateTerminal(entry, killDelayMs);
  }
}

async function waitForTerminalsDrain(timeoutMs = 700): Promise<void> {
  const active = [...running.values()];
  if (active.length === 0) return;
  await Promise.all(
    active.map(
      (entry) =>
        new Promise<void>((resolve) => {
          if (running.get(entry.key) !== entry || entry.child.exitCode !== null || entry.child.signalCode !== null) {
            resolve();
            return;
          }
          const timer = setTimeout(() => {
            if (running.get(entry.key) === entry) {
              try {
                entry.child.kill('SIGKILL');
              } catch {
                // Already exited.
              }
            }
            resolve();
          }, timeoutMs);
          timer.unref?.();
          entry.child.once('close', () => {
            clearTimeout(timer);
            resolve();
          });
        })
    )
  );
}

const ALLOWED_SHELLS: Record<ShellKind, string> = {
  zsh: '/bin/zsh',
  bash: '/bin/bash',
  sh: '/bin/sh',
};

/** Parses `git status --porcelain=v1 -b` output for sidebar workspace metadata. */
export function parseGitPorcelainSummary(stdout: string): ProjectGitSummary {
  const lines = stdout.split(/\r?\n/).filter((line) => line.length > 0);
  let branch: string | undefined;
  let upstream: string | undefined;
  let ahead: number | undefined;
  let behind: number | undefined;
  let staged = 0;
  let unstaged = 0;
  let untracked = 0;
  let totalChanged = 0;

  for (const line of lines) {
    if (line.startsWith('## ')) {
      const rest = line.slice(3).trim();
      const noCommits = /^No commits yet on (.+)$/.exec(rest) ?? /^Initial commit on (.+)$/.exec(rest);
      if (noCommits) {
        branch = noCommits[1].trim();
        continue;
      }
      if (rest.startsWith('HEAD (')) {
        branch = 'HEAD';
        continue;
      }
      const bracketMatch = /\s+\[([^\]]+)\]$/.exec(rest);
      const branchPart = bracketMatch ? rest.slice(0, bracketMatch.index) : rest;
      if (bracketMatch) {
        const aheadMatch = /ahead (\d+)/.exec(bracketMatch[1]);
        const behindMatch = /behind (\d+)/.exec(bracketMatch[1]);
        if (aheadMatch) ahead = Number(aheadMatch[1]);
        if (behindMatch) behind = Number(behindMatch[1]);
      }
      const dots = branchPart.indexOf('...');
      if (dots >= 0) {
        branch = branchPart.slice(0, dots).trim();
        upstream = branchPart.slice(dots + 3).trim() || undefined;
      } else {
        branch = branchPart.trim();
      }
      continue;
    }
    if (line.startsWith('!! ')) continue;
    if (line.startsWith('?? ')) {
      untracked += 1;
      totalChanged += 1;
      continue;
    }
    if (line.length >= 2) {
      const x = line[0];
      const y = line[1];
      if (x !== ' ' && x !== '?') staged += 1;
      if (y !== ' ' && y !== '?') unstaged += 1;
      totalChanged += 1;
    }
  }

  return { isGitRepo: true, branch, upstream, ahead, behind, staged, unstaged, untracked, totalChanged };
}

function bindInbox(win: BrowserWindow) {
  ipcMain.handle('swarm:finder', async (e, id: string) => {
    if (!trusted(e)) throw new Error('仅限主窗口');
    const epoch = navigationEpoch;
    const p = await project(id);
    if (epoch === navigationEpoch && trusted(e)) shell.showItemInFolder(p.path);
  });
  ipcMain.handle('swarm:gitSummary', async (e, id: string): Promise<ProjectGitSummary> => {
    if (!trusted(e) || typeof id !== 'string') throw new Error('仅限主窗口');
    const p = await project(id);
    const dotGit = path.join(p.path, '.git');
    if (!existsSync(dotGit)) {
      return { isGitRepo: false, staged: 0, unstaged: 0, untracked: 0, totalChanged: 0 };
    }
    try {
      const meta = lstatSync(dotGit);
      // Require an actual local .git directory (reject symlinks and external gitdir pointer files).
      if (!meta.isDirectory()) {
        return { isGitRepo: false, staged: 0, unstaged: 0, untracked: 0, totalChanged: 0 };
      }
      const { stdout } = await execFileAsync(
        'git',
        [
          '-C',
          p.path,
          '-c',
          'core.fsmonitor=false',
          '-c',
          'core.untrackedCache=false',
          'status',
          '--porcelain=v1',
          '-b',
          '--untracked-files=normal',
        ],
        {
          env: {
            ...cliEnvironment(),
            GIT_OPTIONAL_LOCKS: '0',
            GIT_CEILING_DIRECTORIES: path.dirname(p.path),
            GIT_CONFIG_NOSYSTEM: '1',
          },
          timeout: 3500,
          maxBuffer: 512 * 1024,
        }
      );
      return parseGitPorcelainSummary(String(stdout ?? ''));
    } catch (err) {
      console.warn('[swarm:gitSummary] read skipped:', err instanceof Error ? err.message : String(err));
      return { isGitRepo: false, staged: 0, unstaged: 0, untracked: 0, totalChanged: 0 };
    }
  });
  ipcMain.handle('swarm:openEditor', async (e, id: string): Promise<ActionResult> => {
    if (!trusted(e) || typeof id !== 'string') throw new Error('仅限主窗口');
    const epoch = navigationEpoch;
    const p = await project(id);
    if (epoch !== navigationEpoch || !trusted(e)) return { ok: false, error: '窗口已切换' };
    if (process.platform === 'darwin') {
      try {
        await execFileAsync('open', ['-a', 'Visual Studio Code', p.path], { timeout: 5000 });
        return { ok: true, detail: 'Visual Studio Code' };
      } catch {
        // Fallback to `code` CLI below if macOS app bundle name differs.
      }
    }
    try {
      await execFileAsync('code', [p.path], { env: cliEnvironment(), timeout: 5000 });
      return { ok: true, detail: 'code' };
    } catch {
      return { ok: false, error: '未检测到 VS Code，请确认已安装 Visual Studio Code' };
    }
  });
  ipcMain.handle('swarm:openShell', async (e): Promise<ActionResult> => {
    if (!trusted(e)) throw new Error('仅限主窗口');
    return { ok: false, error: '已改为在应用当前对话内打开终端' };
  });
  ipcMain.handle('swarm:scan', async (e, id: string) => {
    if (!trusted(e) || typeof id !== 'string') throw new Error('仅限主窗口');
    if (!scanning.has(id)) {
      const op = scan(id).finally(() => {
        scanning.delete(id);
        if (canSendToMainWindow()) win.webContents.send('swarm:changed', 'state');
      });
      scanning.set(id, op);
    }
    return scanning.get(id);
  });
  ipcMain.handle('swarm:search', async (e, text: string) => {
    if (!trusted(e) || typeof text !== 'string' || !text.trim() || text.length > 512) return [];
    const result = await ask('searchHistory', { text });
    if (result.ok === false) throw new Error(result.error);
    return result.matches || [];
  });
  const openTerminal = async (
    e: IpcMainInvokeEvent,
    id: string,
    cols: number,
    rows: number,
    tabId?: unknown,
    piDialog?: unknown
  ) => {
    if (
      !trusted(e) ||
      typeof id !== 'string' ||
      !Number.isInteger(cols) ||
      !Number.isInteger(rows) ||
      cols < 2 ||
      rows < 1 ||
      cols > 1000 ||
      rows > 1000
    )
      throw new Error('仅限桌面会话');
    if (tabId !== undefined && (typeof tabId !== 'string' || !TAB_ID_PATTERN.test(tabId))) {
      throw new Error('无效的终端标签标识');
    }
    const normalizedTabId = typeof tabId === 'string' ? tabId : undefined;
    const isShellPrefix = normalizedTabId?.startsWith('shell-') ?? false;
    const shellMatch = normalizedTabId ? /^shell-(zsh|bash|sh)-\d+$/.exec(normalizedTabId) : null;
    if (isShellPrefix && !shellMatch) {
      throw new Error('不支持的终端 Shell 类型');
    }
    if (piDialog !== undefined && (!isPiDialogName(piDialog) || !normalizedTabId?.startsWith('dialog-'))) {
      throw new Error('无效的 Pi 交互命令');
    }
    if (!piDialog && normalizedTabId?.startsWith('dialog-')) throw new Error('缺少交互命令');
    if (shellMatch || piDialog) {
      if (!isNonEmptyId(id, 128)) throw new Error('仅限桌面会话');
      // A pending handoff can reuse the session directory, never the previous agent's history.
      const draft = piDialog && /^draft:([a-z0-9_-]+):([a-f0-9-]{36})$/.exec(id);
      if (draft && (piDialog === 'tree' || draft[1] === 'pi')) throw new Error('该命令需要匹配的原生会话');
      if (shellMatch) {
        const binary = ALLOWED_SHELLS[shellMatch[1] as ShellKind];
        if (!existsSync(binary)) throw new Error(`本机未找到 ${binary}`);
      }
      const slotKey = terminalSlotKey(id, normalizedTabId);
      if (opening.has(slotKey) || hasRunningSlot(slotKey)) throw new Error('该会话已有终端');
      if (countSessionTerminals(id) >= MAX_TERMINALS_PER_SESSION || countTotalTerminals() >= MAX_TERMINALS_TOTAL) {
        throw new Error('已达并发终端数量上限');
      }
      const epoch = navigationEpoch;
      const locksSession = piDialog === 'tree';
      if (locksSession && hasLockingSessionTerminal(id)) throw new Error('此会话的原生工具已在运行');
      const openingEntry: OpeningTerminal = {
        id,
        slotKey,
        tabId: normalizedTabId,
        epoch,
        sessionLock: locksSession ? 'tree' : undefined,
      };
      opening.set(slotKey, openingEntry);
      try {
        if (piDialog) {
          const catalog = await readCommands(e, 'pi');
          if (
            !catalog.supported ||
            !catalog.commands.some((c) => c.name === piDialog && c.kind === 'execute' && c.source === 'native')
          ) {
            throw new Error('当前 Pi 不支持此交互命令');
          }
        }
        let folder = '';
        let identity: string | undefined;
        let resolvedProjectId: string | undefined;
        let nativeId: string | undefined;
        if (id === 'home') {
          folder = realpathSync(homedir());
          const meta = lstatSync(folder, { bigint: true });
          identity = `${meta.dev}:${meta.ino}`;
        } else if (grants.has(id)) {
          const granted = peekDirectoryGrant(id);
          if (granted.ok === false) throw new Error(granted.error);
          folder = granted.workspace;
          identity = granted.workspaceIdentity;
        } else {
          const state = await snapshot();
          const proj = state.projects.find((p) => p.id === id && !p.removed);
          if (proj) {
            folder = proj.path;
            identity = proj.identity;
            resolvedProjectId = proj.id;
          } else {
            const sessionId = draft ? draft[2] : id;
            const session = state.sessions.find((s) => s.id === sessionId && !s.hidden && !s.archived);
            if (!session) throw new Error('找不到对应的工作区或会话');
            if (
              piDialog &&
              (session.kind !== 'solo' ||
                (session.soloProfile?.agent ?? session.targetId) !== (draft ? draft[1] : 'pi') ||
                session.status === 'running' ||
                session.status === 'stopping')
            ) {
              throw new Error('此会话暂不可执行 Pi 交互命令');
            }
            if (locksSession && session.native?.agent === 'pi' && session.native.resume) nativeId = session.native.id;
            const groupProjId =
              session.projectId ||
              (session.kind === 'group' ? state.groups.find((g) => g.id === session.targetId)?.projectId : undefined);
            if (groupProjId) {
              const p = state.projects.find((item) => item.id === groupProjId && !item.removed);
              if (!p) throw new Error('项目不存在或已移除');
              folder = p.path;
              identity = p.identity;
              resolvedProjectId = p.id;
            } else if (session.workspace) {
              if (!session.workspaceIdentity) throw new Error('无法核验会话的工作目录，请重新选择工作区。');
              folder = session.workspace;
              identity = session.workspaceIdentity;
            } else if (piDialog) {
              if (locksSession && !nativeId) throw new Error('此命令需要可续接的 Pi 原生会话。');
              if (piDialog === 'trust') throw new Error('请先选择工作区。');
              ({ folder, identity } = privateSessionDirectory(session.id));
            } else {
              folder = realpathSync(homedir());
              const meta = lstatSync(folder, { bigint: true });
              identity = `${meta.dev}:${meta.ino}`;
            }
          }
        }
        if (locksSession && !nativeId) throw new Error('此命令需要可续接的 Pi 原生会话。');
        if (piDialog === 'trust' && folder === realpathSync(homedir())) throw new Error('请先选择工作区。');
        openingEntry.project = resolvedProjectId;
        checkFolder(folder, identity);
        if (
          epoch !== navigationEpoch ||
          !trusted(e) ||
          opening.get(slotKey)?.epoch !== epoch ||
          hasRunningSlot(slotKey)
        )
          throw new Error('该会话的原生工具已启动或窗口已切换');
        const file = path.join(bundlePath(), 'swarm-terminal');
        const child = spawn(file, [], {
          cwd: app.getPath('userData'),
          stdio: 'pipe',
          env: cliEnvironment(),
        });
        const key = randomUUID();
        const entry: RunningTerminal = {
          id,
          key,
          slotKey,
          tabId: normalizedTabId,
          child,
          project: resolvedProjectId,
          epoch,
          closing: false,
          sessionLock: openingEntry.sessionLock,
        };
        running.set(key, entry);
        let detail = '';
        let notifiedClose = false;
        const post = (data: Buffer | null, reason?: string) => {
          if (data === null) {
            if (notifiedClose) return;
            notifiedClose = true;
          }
          if (canSendToMainWindow(epoch)) win.webContents.send('swarm:output', id, key, data, reason);
        };
        child.stdout.on('data', (data) => post(data));
        child.stderr.on('data', (b) => {
          detail = (detail + b.toString()).slice(-480);
        });
        child.on('error', () => {
          detail = '无法启动内置终端';
          if (!child.pid) {
            clearTerminalKillTimer(entry);
            if (running.get(key) === entry) running.delete(key);
            post(null, detail);
          }
        });
        child.stdin.on('error', () => {
          detail = '终端输入已关闭';
        });
        child.once('close', (code) => {
          clearTerminalKillTimer(entry);
          if (running.get(key) === entry) running.delete(key);
          post(null, detail || (code ? '终端退出：' + code : ''));
        });
        child.stdin.write(
          JSON.stringify({
            agent: shellMatch ? shellMatch[1] : 'pi',
            piDialog,
            nativeId,
            workspace: folder,
            identity,
            cols,
            rows,
          }) + '\n'
        );
        return key;
      } finally {
        if (opening.get(slotKey)?.epoch === epoch) opening.delete(slotKey);
      }
    }
    if (!/^[a-f0-9-]{36}$/.test(id)) throw new Error('仅限桌面会话');
    if (hasLockingSessionTerminal(id, true)) throw new Error('请先关闭此会话中的 Pi 会话树。');
    const slotKey = terminalSlotKey(id, normalizedTabId);
    if (opening.has(slotKey) || hasRunningSlot(slotKey)) throw new Error('该会话已有终端');
    if (countSessionTerminals(id) >= MAX_TERMINALS_PER_SESSION || countTotalTerminals() >= MAX_TERMINALS_TOTAL) {
      throw new Error('已达并发终端数量上限');
    }
    const epoch = navigationEpoch;
    opening.set(slotKey, { id, slotKey, tabId: normalizedTabId, epoch, sessionLock: 'native' });
    try {
      const session = (await snapshot()).sessions.find((s) => s.id === id);
      if (
        !session ||
        session.kind !== 'solo' ||
        session.hidden ||
        session.archived ||
        session.status === 'running' ||
        session.status === 'stopping' ||
        (session.native && !session.native.resume)
      )
        throw new Error('此会话暂不可在原工具中打开');
      if (session.targetId === 'dsh') throw new Error('DSH 通过 headless 会话连接，不提供原生终端。');
      if (!isLocalAgent(session.targetId) || !installed().includes(session.targetId))
        throw new Error('未安装该命令行工具');
      let folder = session.workspace,
        identity = session.workspaceIdentity;
      if (session.projectId) {
        const p = await project(session.projectId);
        folder = p.path;
        identity = p.identity;
      }
      if (!folder) ({ folder, identity } = privateSessionDirectory(session.id));
      checkFolder(folder, identity);
      if (epoch !== navigationEpoch || !trusted(e) || opening.get(slotKey)?.epoch !== epoch || hasRunningSlot(slotKey))
        throw new Error('该会话的原生工具已启动或窗口已切换');
      const file = path.join(bundlePath(), 'swarm-terminal');
      const child = spawn(file, [], {
        cwd: app.getPath('userData'),
        stdio: 'pipe',
        env: cliEnvironment(),
      });
      const key = randomUUID();
      const entry: RunningTerminal = {
        id,
        key,
        slotKey,
        tabId: normalizedTabId,
        child,
        project: session.projectId,
        epoch,
        closing: false,
        sessionLock: 'native',
      };
      running.set(key, entry);
      let detail = '';
      let notifiedClose = false;
      const post = (data: Buffer | null, reason?: string) => {
        if (data === null) {
          if (notifiedClose) return;
          notifiedClose = true;
        }
        if (canSendToMainWindow(epoch)) win.webContents.send('swarm:output', id, key, data, reason);
      };
      child.stdout.on('data', (data) => post(data));
      child.stderr.on('data', (b) => {
        detail = (detail + b.toString()).slice(-480);
      });
      child.on('error', () => {
        detail = '无法启动原生终端';
        if (!child.pid) {
          clearTerminalKillTimer(entry);
          if (running.get(key) === entry) running.delete(key);
          post(null, detail);
        }
      });
      child.stdin.on('error', () => {
        detail = '终端输入已关闭';
      });
      child.once('close', (code) => {
        clearTerminalKillTimer(entry);
        if (running.get(key) === entry) running.delete(key);
        post(null, detail || (code ? '原生工具退出：' + code : ''));
      });
      child.stdin.write(
        JSON.stringify({
          agent: session.targetId,
          workspace: folder,
          identity,
          nativeId: session.native?.id,
          cols,
          rows,
        }) + '\n'
      );
      return key;
    } finally {
      if (opening.get(slotKey)?.epoch === epoch) opening.delete(slotKey);
    }
  };
  ipcMain.handle('swarm:open', openTerminal);
  ipcMain.handle('swarm:input', (event, id: string, key: string, input: string) => {
    const item = typeof key === 'string' ? running.get(key) : undefined;
    if (
      !trusted(event) ||
      typeof id !== 'string' ||
      !item ||
      item.closing ||
      item.id !== id ||
      item.key !== key ||
      item.epoch !== navigationEpoch ||
      typeof input !== 'string' ||
      input.length > 16384 ||
      !item.child.stdin.writable
    )
      throw new Error('终端已关闭或输入过长');
    if (item.child.stdin.writableLength > 256 * 1024) throw new Error('终端繁忙，请稍后再输入');
    return new Promise<void>((resolve, reject) =>
      item.child.stdin.write(JSON.stringify({ input }) + '\n', (err) => (err ? reject(err) : resolve()))
    );
  });
  ipcMain.removeAllListeners('swarm:tty');
  ipcMain.on(
    'swarm:tty',
    (event, id: string, key: string, body: { input?: string; cols?: number; rows?: number; close?: boolean }) => {
      const item = typeof key === 'string' ? running.get(key) : undefined;
      if (
        !trusted(event) ||
        typeof id !== 'string' ||
        !item ||
        item.id !== id ||
        item.key !== key ||
        item.epoch !== navigationEpoch ||
        !body ||
        typeof body !== 'object'
      )
        return;
      if (body.close) {
        terminateTerminal(item);
        return;
      }
      if (item.closing || !item.child.stdin.writable) return;
      if (
        Number.isInteger(body.cols) &&
        Number.isInteger(body.rows) &&
        Number(body.cols) >= 2 &&
        Number(body.cols) <= 1000 &&
        Number(body.rows) >= 1 &&
        Number(body.rows) <= 1000
      )
        item.child.stdin.write(JSON.stringify({ cols: body.cols, rows: body.rows }) + '\n');
    }
  );
}

export async function stopSwarmDaemon(): Promise<void> {
  invalidateWindowSession(500);
  const terminalsDrain = waitForTerminalsDrain(700);
  const current = worker;
  if (!current || current.closed) {
    await terminalsDrain;
    return;
  }
  try {
    await callUdsV2({
      socketPath: path.join(current.sockDir, 'runtime.sock'),
      secret: current.secret,
      role: 'runtime',
      op: 'Shutdown',
      body: {},
      timeoutMs: 800,
    });
  } catch {
    if (!current.closed) current.child.kill('SIGTERM');
  }
  await Promise.all([
    terminalsDrain,
    new Promise<void>((resolve) => {
      if (current.closed) {
        resolve();
        return;
      }
      const timer = setTimeout(() => {
        if (!current.closed) current.child.kill('SIGTERM');
        resolve();
      }, 600);
      timer.unref?.();
      current.child.once('close', () => {
        clearTimeout(timer);
        resolve();
      });
    }),
  ]);
  if (worker === current) {
    current.closed = true;
    worker = undefined;
  }
}
