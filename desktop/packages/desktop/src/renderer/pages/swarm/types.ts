import type {
  AgentOptionsCatalog,
  PiDialogName,
  SlashCommandActionKind,
  SlashCommandCatalog,
  SlashCommandDescriptor,
  SlashCommandOrigin,
} from '../../../../../../swarm-adapter/shared/types';

export { isPiDialogName } from '../../../../../../swarm-adapter/shared/types';
export type { PiDialogName, SlashCommandActionKind, SlashCommandCatalog, SlashCommandDescriptor, SlashCommandOrigin };

export type Agent = 'pi' | 'cursor' | 'codex' | 'claude' | 'opencode' | 'antigravity' | 'dsh' | 'acp';
export type Profile = {
  agent: Agent;
  model?: string;
  contextWindow?: string;
  reasoningEffort?: string;
  speedMode?: string;
};
export type SoloProfile = Profile & { permissionMode?: 'chat' | 'plan' | 'ask' };
export type ToolCatalog = Omit<AgentOptionsCatalog, 'error'> & { unavailable?: boolean };
export type Bot = Omit<Profile, 'agent'> & {
  agent: Agent | 'direct';
  providerId?: string;
  avatar?: string;
  id: string;
  name: string;
  enabled: boolean;
  routingPrompt: string;
  lightweightV4?: boolean;
  controlledEditsV4?: boolean;
  presetGreeting?: string;
  systemPrompt?: string;
  permissionMode: 'chat' | 'plan' | 'ask' | 'agent' | 'full';
  extraModels?: Profile[];
  allowedPeerIds?: string[];
  fallbackBotIds?: string[];
  timeoutMs?: number;
  idleTimeoutMs?: number;
  extraArgs?: string[];
  cliCommand?: string;
  useAcp?: boolean;
  maxTotalTokens?: number;
  tokenWarningThreshold?: number;
  sessionPersistence?: boolean;
  warmPool?: boolean;
  seatbeltProfile?: 'off' | 'read_only' | 'workspace_write';
  createdAt: string;
  updatedAt: string;
};
export type Project = { id: string; name: string; path: string; identity: string; pinned: boolean; removed: boolean };
export type NativeSource = { agent: string; id: string; resume: boolean; updatedAt: number };
export type ScanResult = { agent: string; count: number; note?: string };
export type GroupBinding = {
  groupId: string;
  bindingEpoch: string;
  directoryIdentity: string;
};
export type DiffCounts = { added: number; removed: number };
export type PublishMode = 'auto' | 'patch_only';
export type PreparedAttachment =
  | { kind: 'file'; name: string; preview?: string; truncated: boolean; assetId?: string }
  | { kind: 'workspacePath'; path: string; workspaceRevision?: string };
export type GroupTask = {
  id: string;
  botId: string;
  goal: string;
  writePaths: string[];
  targetSha256?: string;
  verify?: string;
  dependsOn?: string[];
};
export type SendExtras = {
  taskPlan?: GroupTask[];
  supplementBotId?: string;
  publishMode?: PublishMode;
  attachments?: PreparedAttachment[];
  workspacePaths?: string[];
};
export type Group = {
  id: string;
  name: string;
  ownerId: string;
  memberIds: string[];
  projectId?: string;
  project?: Project;
  binding?: GroupBinding;
  activeTurnId?: string;
  revision?: string;
};
export type RunActivity = Pick<
  RunNodeTelemetry,
  | 'tools'
  | 'totalToolCalls'
  | 'durationMs'
  | 'usage'
  | 'steps'
  | 'resumed'
  | 'nativeThreadHash'
  | 'context'
  | 'executionLevel'
  | 'executionStrategy'
> & {
  startedAt: number;
  phase?: 'thinking' | 'working' | 'tool' | 'finishing' | null;
  status?: string;
  name?: string;
};
type ExecutionInfo = {
  sdkSetupMs?: number;
  providerCallMs?: number;
  executionLevel?: 'L0' | 'L1' | 'L2' | 'L3' | 'L4';
  executionStrategy?: 'host' | 'preset' | 'light' | 'native' | 'resume' | 'controlled' | 'direct';
};
export type Msg = ExecutionInfo & {
  usage?: RunNodeTelemetry['usage'];
  action?: 'modify' | 'read' | 'review' | 'verify' | 'reuse' | 'greeting' | 'failed' | 'unknown';
  verification?: {
    command: string;
    args: string[];
    key: string;
    version: string;
    inputs: Record<string, string>;
    environment: string;
    status: 'passed' | 'failed' | 'cancelled' | 'stale' | 'unknown';
    exitCode: number | null;
    durationMs: number;
    diagnostic: string | null;
    reusedFrom: string | null;
    boundaryDigest?: string | null;
    executedTests?: number | null;
    acceptance?: Array<{
      id: string;
      priority: 'P0' | 'P1' | 'P2' | 'P3' | 'P4';
      check: string;
      passed: boolean;
    }>;
  };
  routingUsage?: RunNodeTelemetry['usage'] | null;
  routingTraceV5?: ExecutionTrace;
  activity?: RunActivity;
  role: 'user' | 'assistant' | 'system' | 'error';
  agent?: Bot['agent'];
  botUpdatedAt?: string;
  selectedProfile?: Profile;
  botId?: string;
  model?: string;
  attachments?: PreparedAttachment[];
  name: string;
  text: string;
  at: number;
  seq?: string;
  turnId?: string;
  runId?: string;
  rootRunId?: string;
  patchId?: string;
  status?: string;
  routeMode?: 'direct' | 'social_rollcall' | 'focused_task' | 'staged_dag' | 'host' | 'reused';
  standbyBotIds?: string[];
  standbyBotNames?: string[];
  diffs?: { path: string; status: string; added: number | null; removed: number | null; unifiedDiff?: string }[];
  notice?: boolean;
  counts?: DiffCounts;
  changedPaths?: string[];
};
export type ReviewOp =
  | 'listFiles'
  | 'readFile'
  | 'prepareAttachment'
  | 'prepareLocalAttachment'
  | 'prepareWorkspaceScope'
  | 'changes'
  | 'readChange'
  | 'gitChanges'
  | 'gitSides'
  | 'workspacePatch'
  | 'readSnapshot'
  | 'readHistory'
  | 'readFailureReports'
  | 'replaceRun'
  | 'stopTurn'
  | 'runEvents'
  | 'readDiagnostics'
  | 'searchHistory'
  | 'locateHit'
  | 'readHitBlock';
export type ReviewReply<T = Record<string, unknown>> =
  | { ok: true; requestId?: string; data: T }
  | { ok: false; requestId?: string; code: string; error: string; fields?: Record<string, string> };

export type SearchHistoryHitKey = {
  groupId: string;
  turnId: string;
  messageId: string;
  seq: string;
};
export type SearchHistoryHit = {
  key: SearchHistoryHitKey;
  groupName: string;
  senderName: string;
  createdAtMs: number;
  runId?: string;
  snippet: string;
  hitRange: [number, number];
  bodySha: string;
};
export type SearchHistoryData = {
  items: SearchHistoryHit[];
  next?: string | null;
  complete: boolean;
};
export type LocateHitBlock = {
  offset: number;
  text: string;
  next?: number | null;
  length: number;
  bodySha: string;
};
export type LocateHitData = {
  group: {
    id: string;
    name: string;
    coordinatorBotId?: string;
    memberBotIds?: string[];
    status?: string;
    revision?: string;
  };
  selectedTurn: SelectedTurnSnapshot;
  anchor: SnapshotMessageView;
  beforeContext: SnapshotMessageView[];
  afterContext: SnapshotMessageView[];
  hitBlock: LocateHitBlock;
};
export type ReadHitBlockData = {
  text: string;
  next?: number | null;
  offset: number;
  length: number;
  bodySha: string;
};

export type CollabOp =
  | 'enterCollaboration'
  | 'directSubmit'
  | 'delegateSubmit'
  | 'directHistory'
  | 'directSnapshot'
  | 'stopDirect'
  | 'stopSelection'
  | 'listBots'
  | 'dispatchBot'
  | 'getBotRuns'
  | 'hotSwapSlot'
  | 'cancelBotRun'
  | 'openBotManager'
  | 'workbenchHealth'
  | 'workbenchAgentOptions'
  | 'workbenchTestDispatch'
  | 'workbenchUpdateSettings'
  | 'workbenchOnboarding'
  | 'workbenchDiagnose'
  | 'workbenchImportPreview'
  | 'workbenchImportApply'
  | 'workbenchImportStatus'
  | 'workbenchAccess'
  | 'workbenchDelivery'
  | 'workbenchUpdate';
export type StopCollabOp = 'stopDirect' | 'stopSelection' | 'cancelBotRun';
export type CollabReply<T = Record<string, unknown>> =
  | { ok: true; requestId?: string; data: T }
  | { ok: false; requestId?: string; code: string; error: string; fields?: Record<string, string> };

export type EnterCollaborationData = {
  active: boolean;
  scopeRef?: string;
  mode: 'direct' | 'test' | 'delegate';
  hostRef?: string | null;
  projectId?: string | null;
  rootGrantRef?: string | null;
  grantEpoch?: string | null;
  configRevision?: string;
};
export type DirectSubmitData = {
  directTurnId: string;
  operationId: string;
  kind: 'direct' | 'delegate' | 'test';
  status: string;
  rootRunId: string;
  runId: string;
  runIds: string[];
  slotId?: string;
  slotEpoch?: number;
};
export type DirectHistoryItem = {
  directTurnId: string;
  operationId: string;
  hostRef?: string | null;
  kind: string;
  projectId: string;
  task?: string | null;
  status: string;
  revision: string;
  startedMs: number;
  updatedMs: number;
  finishedMs?: number | null;
};
export type DirectHistoryData = {
  items: DirectHistoryItem[];
  nextCursor?: string | null;
};
export type DirectTurnSummary = {
  directTurnId: string;
  operationId: string;
  hostRef?: string | null;
  kind: string;
  projectId: string;
  task?: string | null;
  status: string;
  cancelEpoch: number;
  stopId?: string | null;
  revision: string;
  startedMs: number;
  updatedMs: number;
  finishedMs?: number | null;
  hasRootGrant?: boolean;
};
export type DirectRunView = {
  runId: string;
  dispatchId: string;
  rootRunId: string;
  parentRunId?: string | null;
  slotId?: string | null;
  slotEpoch?: number | null;
  botId: string;
  branchKey?: string | null;
  status: string;
  terminalReceipt?: RunReceiptSummary | null;
  drainReceipt?: DrainReceiptSummary | null;
  handoff?: { status?: string; summary?: string } | null;
  handoffRevision?: number;
};
export type DirectSnapshotData = {
  turn: DirectTurnSummary;
  dispatches: DispatchSummary[];
  runs: DirectRunView[];
  nodes: RunEventsNode[];
  failureReports: FailureReportItem[];
};
export type StopDirectData = {
  directTurnId: string;
  status: string;
  stopId?: string | null;
  cancelEpoch: number;
  revision: string;
  cancelledRunIds?: string[];
  alreadyTerminal?: boolean;
};
export type StopSelectionData = {
  confirmed: boolean;
  deduplicated?: boolean;
  selectionDigest: string;
  kind?: 'session' | 'project' | 'all';
  ref?: string | null;
  roots?: string[];
  nodeCount?: number;
  activeCount?: number;
  stopId?: string;
  alreadyTerminal?: string[];
  cancelledRunIds?: string[];
  pending?: string[];
  unknown?: string[];
  warnings?: string[];
};
export type ListBotsData = {
  bots: Array<Bot & { effectiveEnabled?: boolean; pluginEnabled?: boolean }>;
  pluginEnabled: boolean;
  settingsError?: string | null;
};
export type GetBotRunsData = {
  projects: Array<{
    projectId: string;
    activeTrees: number;
    runs: number;
    errors: number;
    totalTrees: number;
    lastActivityMs: number;
  }>;
  trees: Array<{
    rootRunId: string;
    turnId: string;
    sessionId?: string | null;
    projectId: string;
    startedMs: number;
    finishedMs?: number | null;
    runCount: number;
    gcState: string;
  }>;
  runs: DirectRunView[];
  events: RunEventItem[];
};
export type HotSwapSlotData = {
  slotId: string;
  oldRunId: string;
  newRunId: string;
  oldEpoch: number;
  newEpoch: number;
};
export type CancelBotRunData = {
  runId: string;
  rootRunId: string;
  cascade: boolean;
  cancelledRunIds: string[];
  alreadyTerminal: boolean;
};
export type OpenBotManagerData = {
  view: 'bots' | 'runs' | 'health' | 'live';
  botsCount: number;
  managerPayload: {
    bots: Array<Bot & { effectiveEnabled?: boolean; pluginEnabled?: boolean }>;
    enabledCount: number;
    effectiveEnabledCount: number;
    pluginEnabled: boolean;
    settingsError?: string | null;
    buildId: string;
    uiBuildId: string;
    loadedAt: number;
  };
  summary: string;
};
export type WorkbenchHealthData = {
  health: Array<{
    id: string;
    name: string;
    agent: Bot['agent'];
    updatedAt?: string;
    lastStatus?: string | null;
    lastRunAt?: number | null;
    circuitOpen?: boolean;
    enabled: boolean;
    path?: string | null;
    pathStatus: string;
    loginStatus: string;
    permissionMode: Bot['permissionMode'];
  }>;
};
export type WorkbenchAgentOptionsData = {
  agents: Array<{
    agent: Agent;
    supportsContextWindow: boolean;
    supportsReasoningEffort: boolean;
    supportsSpeedMode: boolean;
    supportsMcpBridge: boolean;
  }>;
  permissionModes: Array<Bot['permissionMode']>;
  seatbeltProfiles: Array<NonNullable<Bot['seatbeltProfile']>>;
};
export type WorkbenchSettingsData = {
  settings: {
    pluginEnabled: boolean;
    locale: 'zh' | 'en';
    theme: 'system' | 'light' | 'dark';
    autoUpdate: boolean;
    maxConcurrentGlobal: number;
    groupEngineV2?: boolean;
    nativeSessionV4?: boolean;
    contextV4?: boolean;
    dispatchV4?: boolean;
    executionV4?: boolean;
    executionV5?: boolean;
    greetingStrategy?: 'light' | 'preset' | 'native';
    maxConcurrentPerAccount?: number;
    maxAccountTokens?: number;
    maxConcurrentPerEngine: number;
    maxConcurrentPerBot: number;
    maxRunsRetained: number;
    revision: string;
  };
  affectedBotsCount: number;
  cancelledRunIds: string[];
};
export type WorkbenchOnboardingData = {
  onboarding: {
    firstRunPending: boolean;
    dismissed: boolean;
    completedAt?: number | null;
    lastScannedAt?: number | null;
    scanning: boolean;
    activeInstalls: number;
    tools: Array<{
      tool: string;
      label: string;
      cliName: string;
      installed: boolean;
      authenticated?: boolean;
      version?: string | null;
      authDetail?: string | null;
      binaryPath?: string | null;
      botId?: string | null;
      botCreated?: boolean;
      installPhase: string;
      installError?: string | null;
    }>;
  };
};
export type AgentHealthResult = {
  agent: Exclude<Agent, 'acp'>;
  installed: boolean;
  authenticated: boolean;
  binaryPath?: string;
  version?: string;
  authDetail?: string;
};
export type PiProviderAuthItem = {
  id: string;
  name: string;
  authType: 'oauth' | 'api_key';
  configured: boolean;
  source?: string;
};
export type AgentAuthStatus = {
  agent: Exclude<Agent, 'acp'>;
  installed: boolean;
  authenticated: boolean;
  version?: string;
  authDetail?: string;
  binaryPath?: string;
  supportsApiKey: boolean;
  supportsBrowserLogin: boolean;
  supportsLogout: boolean;
  providers?: PiProviderAuthItem[];
  loginHint?: string;
};
export type AgentAuthAction =
  | { action: 'status' }
  | { action: 'saveApiKey'; provider?: string; apiKey: string }
  | { action: 'logout'; provider?: string }
  | { action: 'startBrowserLogin'; loginId: string }
  | { action: 'cancelBrowserLogin'; loginId: string };
export type AgentAuthActionResult =
  | {
      ok: true;
      status: AgentAuthStatus;
      message?: string;
      loginUrl?: string;
      deviceCode?: string;
      loginRunning?: boolean;
    }
  | { ok: false; error: string };
export type ToolUpdate = {
  agent: Exclude<Agent, 'acp'>;
  name: string;
  current: string | null;
  latest: string | null;
  canUpgrade: boolean;
  status: string;
};
export type ToolUpdatesResult =
  | { ok: true; tools: ToolUpdate[]; done?: boolean; message?: string }
  | { ok: false; error: string };
export type AgentInfoCommand = 'status' | 'usage' | 'changelog';
export type AgentInfoResult = { ok: true; title: string; content: string } | { ok: false; error: string };
export type WorkbenchDiagnoseData = {
  dryRun: boolean;
  diagnostics?: {
    sqliteVersion: string;
    journalMode: string;
    synchronous: number;
    foreignKeys: boolean;
    activeTrees: number;
    totalTrees: number;
    retention: number;
  };
  gcPreview?: {
    eligibleTrees: number;
    protectedTrees: number;
    eligibleRuns: number;
    eligibleAssets: number;
    token?: string | null;
    fingerprint: string;
  };
  gcResult?: {
    collectedTrees: number;
    protectedTrees: number;
    removedPrivateDirs: number;
  };
};
export type WorkbenchImportRow = {
  number: number;
  id?: string | null;
  name?: string;
  agent?: Agent;
  permissionMode?: Bot['permissionMode'];
  status: string;
  reason?: string;
};
export type WorkbenchImportData = {
  found?: boolean;
  batchId?: string;
  sourceSha?: string;
  localRev?: string;
  status?: string;
  deduplicated?: boolean;
  importedCount?: number;
  skippedConflictCount?: number;
  skippedInvalidCount?: number;
  rows: WorkbenchImportRow[];
};
export type WorkbenchAccessData = {
  enabled: boolean;
  imEnabled: boolean;
  origin?: string;
  proxySeen?: boolean;
  loginCode?: string;
  expiresInSeconds?: number;
};
export type WorkbenchDeliveryData = {
  runId?: string | null;
  directTurnId?: string;
  patchId?: string;
  sha256?: string;
  path?: string;
  patch?: string;
  deduplicated?: boolean;
};
export type WorkbenchUpdateData = {
  currentVersion?: string;
  latestVersion?: string;
  autoUpdate?: boolean;
  activeRunsBlocking?: number;
  phase?: string;
  restartRequired?: boolean;
  reloadRequired?: boolean;
  format?: string;
  uiBuildId?: string;
  uiAbi?: string;
  chunkIndex?: number;
  totalChunks?: number;
  chunk?: string;
  reloaded?: boolean;
  reason?: string;
  buildId?: string;
  codeChanged?: boolean;
  uiChanged?: boolean;
  previousBuildId?: string;
  previousUiBuildId?: string;
  loadedAt?: number;
  cancelledRunsCount?: number;
  cancelledRunsIds?: string[];
};

export type ReviewFileEntry = {
  relativePath: string;
  kind: 'file' | 'dir' | 'directory';
  size?: number;
  version?: string;
};
export type ListFilesData = {
  binding: GroupBinding;
  entries: ReviewFileEntry[];
  next?: string | null;
  complete: boolean;
  skipped?: number;
};
export type ReadFileData = {
  kind: 'text' | 'markdown' | 'code' | 'office' | 'unsupported';
  version: string;
  sha256: string;
  text?: string;
  next?: number | null;
  incomplete?: boolean;
  truncated: boolean;
  reason?: string;
};
export type PrepareAttachmentData = {
  binding: GroupBinding;
  attachments: PreparedAttachment[];
  attachment?: PreparedAttachment;
};
export type PrepareWorkspaceScopeData = {
  binding: GroupBinding;
  paths: string[];
  totalBytes: number;
};
export type RunKey = { groupId: string; turnId: string; runId: string } | { directTurnId: string; runId: string };
export type ChangeFileEntry = {
  path?: string;
  relativePath?: string;
  oldExists: boolean;
  newExists: boolean;
  kind: string;
  eolChange?: boolean;
  counts?: DiffCounts;
  uncountableReason?: string;
  reason?: string;
};
export type ChangeAvailability =
  | 'available'
  | 'running'
  | 'no_changes'
  | 'no_artifact'
  | 'gc_cleaned'
  | 'unavailable'
  | 'corrupt'
  | 'unknown'
  | (string & {});
export type ChangeRunItem = {
  runKey: RunKey;
  dispatchId: string;
  botId: string;
  slotEpoch?: string | number | null;
  modelKey?: string | null;
  senderModel?: string | null;
  anchorSeq?: string | number | null;
  originalStatus?: string | null;
  publication?: string | null;
  availability: ChangeAvailability;
  revision?: string | null;
  files: ChangeFileEntry[];
};
export type ChangesData = {
  items: ChangeRunItem[];
  next?: string | null;
  complete: boolean;
};
export type DiffMappingRow =
  | ['equal' | 'delete' | 'insert', number | null, number | null, number, number]
  | {
      op: 'equal' | 'delete' | 'insert';
      oldLine?: number | null;
      newLine?: number | null;
      start?: number;
      end?: number;
      text?: string;
    };
export type DiffMapping = {
  counts?: DiffCounts;
  eolChange?: boolean;
  rows?: DiffMappingRow[];
  reason?: string;
};
export type ReadChangeRawData = {
  mode: 'raw';
  text: string;
  next?: number | null;
  length: number;
  revision: string;
  sha256?: string | null;
};
export type ReadChangeLinesData = {
  mode?: 'lines';
  revision?: string;
  oldExists: boolean;
  newExists: boolean;
  oldLength: number;
  newLength: number;
  side: 'old' | 'new';
  offset: number;
  text: string;
  next?: number | null;
  mapping: DiffMapping;
};
export type GitSection = 'staged' | 'unstaged' | 'untracked' | 'conflict';
export type GitChangeEntry = {
  entryId: string;
  section: GitSection;
  path: string;
  status: string;
  sides: {
    oldExists?: boolean;
    newExists?: boolean;
    conflictStages?: [boolean, boolean, boolean] | null;
    [key: string]: unknown;
  };
  comparable: boolean;
  reason?: string | null;
};
export type GitChangesData = {
  binding: GroupBinding;
  stagedAvailable?: boolean;
  snapshot: string;
  entries: GitChangeEntry[];
  next?: string | null;
  complete: boolean;
  limited?: boolean;
};
export type GitSidesData = ReadChangeLinesData;
export type WorkspacePatchPrepareData = {
  runId: string;
  patchId: string;
  revision: string;
  sha256: string;
  changedPaths: string[];
  originalStatus: string;
  canApply: boolean;
  reviewId: string;
  expiresInMs: number;
  applySeq: string;
};
export type WorkspacePatchDiscardData = {
  runId: string;
  discarded: boolean;
};
export type WorkspacePatchConfirmData = {
  runId: string;
  patchId: string;
  publication: string;
  applySeq?: string | null;
  deduplicated?: boolean;
  currentApplySeq?: string | null;
};
export type TurnSummary = {
  id: string;
  groupId: string;
  executionId?: string;
  status: string;
  triggerMode?: string;
  cancelEpoch?: number;
  stopId?: string | null;
  errorCode?: string | null;
  errorMessage?: string | null;
  summaryText?: string | null;
  userMessageSeq?: string;
};
export type DispatchSummary = {
  id: string;
  turnId: string;
  planOrder: number;
  phase: string;
  planItemId?: string | null;
  modelKey?: string | null;
  rootBotId: string;
  dispatchState: string;
  observedEpoch?: number;
};
export type RunReceiptSummary = {
  status: string;
  reasonCode: string;
  exitCode?: number | null;
  finishedAtMs?: number;
  summary?: string | null;
  outputRef?: string | null;
};
export type DrainReceiptSummary = {
  verdict: string;
  stopId?: string | null;
  observedAtMs?: number;
};
export type RunSnapshotView = {
  runId: string;
  turnId: string;
  dispatchId: string;
  rootRunId: string;
  slotEpoch?: number | null;
  botId: string;
  senderModel?: string | null;
  admittedEpoch?: number;
  throughSourceSeq?: number;
  processStage?: string | null;
  terminalReceipt?: RunReceiptSummary | null;
  drainReceipt?: DrainReceiptSummary | null;
};
export type SelectedTurnSnapshot = {
  workspaceTurn?: boolean;
  turn: TurnSummary;
  dispatches: DispatchSummary[];
  runs: RunSnapshotView[];
};
export type SnapshotMessageView = {
  seq: string;
  id: string;
  turnId: string;
  senderType: string;
  senderBotId?: string | null;
  senderName: string;
  senderModel?: string | null;
  msgKind: string;
  contentMd: string;
  attachments?: PreparedAttachment[];
  runId?: string | null;
};
export type ReadSnapshotData = {
  group: {
    id: string;
    name: string;
    coordinatorBotId?: string;
    memberBotIds?: string[];
    status?: string;
    revision?: string;
  };
  revision: string;
  lastReadSeq: string;
  latestSeq: string;
  activeTurns: TurnSummary[];
  recentTurns: TurnSummary[];
  selectedTurn?: SelectedTurnSnapshot | null;
  recentMessages: SnapshotMessageView[];
  watchedMessages?: SnapshotMessageView[];
};
export type ReadHistoryData = {
  items: SnapshotMessageView[];
  nextCursor?: string | null;
  truncated: boolean;
  revision: string;
};
export type FailureReportItem = {
  runId: string;
  dispatchId: string;
  botId: string;
  slotId?: string | null;
  slotEpoch?: number | null;
  classification: string;
  reason: string;
  completedSteps?: number;
  touchedFiles?: string[];
  suggestedAction?: string;
  replacementCandidates?: string[];
};
export type ReadFailureReportsData = {
  reports: FailureReportItem[];
};
export type ReplaceRunData = {
  turnId: string;
  dispatchId: string;
  slotId?: string;
  slotEpoch: number;
  runId?: string;
  rootRunId?: string;
};
export type StopTurnData = {
  turnId: string;
  status: string;
  stopId?: string | null;
  cancelEpoch?: number;
  revision?: string;
};
export type ExecutionTrace =
  | { granularity: 'unavailable'; partial: true; workerMs?: number }
  | {
      granularity: 'response' | 'step' | 'aggregate';
      partial: boolean;
      workerMs: number;
      elapsedMs: number;
      cliSpawnMs?: number;
      firstEventMs?: number;
      lastEventMs?: number;
      firstRequestMs?: number;
      hostPromptBytes: number;
      adapterPromptBytes?: number;
      promptRepeatBytes?: number;
      repeatedQueryPrefixBytes?: number;
      responses: Array<{ atMs: number; failed: boolean; usage?: RunNodeTelemetry['usage'] }>;
      calls: Array<{
        after: number;
        kind: 'read' | 'search' | 'edit' | 'shell' | 'other';
        startMs?: number;
        endMs?: number;
        failed?: boolean;
        request?: string;
        result?: string;
        repeatedRequest?: boolean;
        repeatedResult?: boolean;
        resultSource?: 'execution' | 'message';
        textBytes?: number;
        repeatedTextBytes?: number;
      }>;
    };
export type RunNodeTelemetry = ExecutionInfo & {
  traceV5?: ExecutionTrace;
  context?: {
    promptBytes?: number;
    projectionBytes: number;
    estimatedTokens: number;
    inlineBytes: number;
    budgetExceeded: boolean;
    incomplete: boolean;
    rotated: boolean;
    indexed: boolean;
  };
  resumed?: boolean;
  nativeThreadHash?: string;
  durationMs?: number;
  requestedModel?: string;
  reportedModel?: string;
  usage?: {
    inputTokens?: number;
    outputTokens?: number;
    thinkingTokens?: number;
    partial?: boolean;
    cacheReadTokens?: number;
    cacheWriteTokens?: number;
    totalTokens: number;
  };
  steps?: {
    value: number;
    unit: 'turn' | 'step' | 'call';
    partial?: boolean;
  };
  tools?: Array<{ name: string; count: number; running: number; errors: number }>;
  totalToolCalls?: number;
  throughSeq?: number;
};
export type RunEventsNode = {
  runId: string;
  parentRunId?: string | null;
  slotId?: string | null;
  slotEpoch?: number | null;
  botId: string;
  botName?: string;
  status: string;
  current?: boolean | null;
  startedAt?: string;
  finishedAt?: string;
  lastActivityAt?: string;
  alive?: boolean;
  idleMs?: number;
  callDepth?: number;
  supersededByRunId?: string | null;
  fromRunIds?: string[];
  peerReadRunIds?: string[];
  handoff?: { status?: string; summary?: string } | null;
  output?: string;
  error?: string;
  patchId?: string | null;
  telemetry?: RunNodeTelemetry | null;
};
export type RunEventItem = {
  seq: number;
  kind: string;
  atMs: number;
  payload: Record<string, unknown> & { telemetry?: RunNodeTelemetry };
};
export type RunEventsStream = {
  runId: string;
  events: RunEventItem[];
  nextSeq: number;
  earliestSeq?: number | null;
  hasMore: boolean;
};
export type RunEventsData = {
  rootRunId: string;
  groupId: string;
  turnId: string;
  nodes: RunEventsNode[];
  streams: RunEventsStream[];
};
export type DiagnosticRecord = {
  atMs: number;
  operation: string;
  actorKind: string;
  code: string;
  elapsedMs: number;
  count: number;
};
export type ReadDiagnosticsData = {
  records: DiagnosticRecord[];
};
export type ReviewTabKey = 'files' | 'changes' | 'topology' | 'receipts';
export type ProjectGitSummary = {
  isGitRepo: boolean;
  branch?: string;
  upstream?: string;
  ahead?: number;
  behind?: number;
  staged: number;
  unstaged: number;
  untracked: number;
  totalChanged: number;
};

export type ShellKind = 'zsh' | 'bash' | 'sh';
export type ActionResult = { ok: boolean; detail?: string; error?: string };

export type Session = {
  liveActivity?: Record<string, RunActivity>;
  id: string;
  title: string;
  kind: 'solo' | 'bot' | 'group';
  targetId: string;
  workspace: string;
  workspaceIdentity?: string;
  projectId?: string;
  native?: NativeSource;
  soloProfile?: SoloProfile;
  pinned?: boolean;
  favorite?: boolean;
  archived?: boolean;
  hidden?: boolean;
  unread?: boolean;
  updatedAt?: number;
  renamed?: boolean;
  lastIntent?: string;
  status: 'idle' | 'running' | 'stopping' | 'failed' | 'stopped' | 'done' | 'unknown';
  pagedHistory?: boolean;
  latestSeq?: string;
  lastPreview?: Msg;
  messages: Msg[];
};
export type State = {
  settings?: {
    groupEngineV2?: boolean;
    nativeSessionV4?: boolean;
    contextV4?: boolean;
    dispatchV4?: boolean;
    executionV4?: boolean;
    executionV5?: boolean;
    greetingStrategy?: 'light' | 'preset' | 'native';
  };
  projects: Project[];
  bots: Bot[];
  groups: Group[];
  sessions: Session[];
};
export type Directory = { ref: string; label: string };
export type Reply =
  | { ok: true; data: State; createdId?: string; matches?: string[]; partial?: boolean; accepted?: false }
  | { ok: true; accepted: true; data?: never; createdId?: never; matches?: never; partial?: never }
  | { ok: false; error: string };
export type Request = (op: string, body: Record<string, unknown>) => Promise<string | undefined>;
export const TOOLS = {
  pi: 'Pi',
  cursor: 'Cursor',
  codex: 'Codex',
  claude: 'Claude Code',
  opencode: 'OpenCode',
  antigravity: 'Antigravity',
  dsh: 'DSH',
};
export const active = (s: Session) => s.status === 'running' || s.status === 'stopping';
declare global {
  interface Window {
    swarm?: {
      request: (op: string, body: Record<string, unknown>) => Promise<Reply>;
      review?: <T = Record<string, unknown>>(
        op: ReviewOp,
        body: Record<string, unknown>,
        intentId?: string
      ) => Promise<ReviewReply<T>>;
      choose: () => Promise<Directory | null>;
      scan: (id: string) => Promise<ScanResult[]>;
      finder: (id: string) => Promise<void>;
      gitSummary?: (id: string) => Promise<ProjectGitSummary>;
      openEditor?: (id: string) => Promise<ActionResult>;
      openShell?: (projectId?: string, shell?: ShellKind) => Promise<ActionResult>;
      search: (text: string) => Promise<string[]>;
      nativeOpen: (id: string, cols: number, rows: number, tabId?: string, piDialog?: PiDialogName) => Promise<string>;
      nativeWrite: (id: string, key: string, input: string) => Promise<void>;
      nativeResize: (id: string, key: string, cols: number, rows: number) => void;
      nativeEnd: (id: string, key: string) => void;
      nativeListen: (
        handler: (id: string, key: string, data: Uint8Array | null, reason?: string) => void
      ) => () => void;
      tools: () => Promise<string[]>;
      health?: (agent?: Agent) => Promise<AgentHealthResult[]>;
      toolUpdates?: () => Promise<ToolUpdatesResult>;
      upgradeTool?: (agent: Agent) => Promise<ToolUpdatesResult>;
      agentAuth?: (agent: Agent, action: AgentAuthAction) => Promise<AgentAuthActionResult>;
      agentInfo?: (agent: Agent, command: AgentInfoCommand) => Promise<AgentInfoResult>;
      catalog: (agent: Agent) => Promise<ToolCatalog>;
      commands?: (agent: Agent, cwd?: string) => Promise<SlashCommandCatalog>;
      collab?: <T = Record<string, unknown>>(
        op: CollabOp,
        body: Record<string, unknown>,
        intentId?: string
      ) => Promise<CollabReply<T>>;
      listen: (changed: (status: string) => void) => () => void;
    };
  }
}
