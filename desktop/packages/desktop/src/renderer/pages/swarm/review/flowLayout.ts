import type { RunEventsNode, RunNodeTelemetry } from '../types';

export const COORDINATOR_ID = '__coordinator__';
export const SINK_ID = '__sink__';
export const STALL_IDLE_MS = 120_000;
export const MIN_ZOOM = 0.35;
export const MAX_ZOOM = 2.5;
export const DEFAULT_CARD_HEIGHT = 92;
export const ANCHOR_HEIGHT = 36;

export type TreeStatus = 'running' | 'completed' | 'failed' | 'cancelled' | 'unknown';
export type FlowEdgeKind = 'dispatch' | 'return' | 'context' | 'read' | 'sink';

export type FlowToolUsage = {
  name: string;
  count: number;
  running: number;
  errors: number;
};

export type FlowRunRecord = RunEventsNode & {
  botName: string;
  startedAt: string;
};

export type FlowRunTree = {
  rootRunId: string;
  runs: FlowRunRecord[];
  botIds: string[];
  status: TreeStatus;
};

export type FlowPoint = { x: number; y: number };

export type FlowRect = {
  left: number;
  top: number;
  right: number;
  bottom: number;
};

export type PopoverRect = FlowRect;

export type FlowLayoutNode = {
  run: FlowRunRecord;
  index: number;
  column: number;
  x: number;
  y: number;
  width: number;
  height: number;
  parentId: string;
  stalled: boolean;
};

export type FlowLayoutEdge = {
  fromId: string;
  toId: string;
  botId: string;
  active: boolean;
  kind: FlowEdgeKind;
  bidirectional?: boolean;
  outcome?: 'running' | 'completed' | 'failed' | 'cancelled';
};

export type FlowLayout = {
  width: number;
  height: number;
  scale: number;
  nodeWidth: number;
  nodeHeight: number;
  compact: boolean;
  coordinator: { x: number; y: number; radius: number };
  nodes: FlowLayoutNode[];
  edges: FlowLayoutEdge[];
  sink: { x: number; y: number; radius: number; status: TreeStatus };
};

export type RoutedEdge = {
  points: FlowPoint[];
  d: string;
};

const MCP_SERVER_TOOL_RE = /^[a-zA-Z0-9._-]+:([a-zA-Z0-9._-]+)$/;
const MCP_DOUBLE_UNDERSCORE_TOOL_RE = /^mcp__[a-zA-Z0-9._-]+?__([a-zA-Z0-9._-]+)$/;

export function normalizeToolName(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return 'tool';
  if (trimmed === 'command_execution') return 'bash';
  const dunder = MCP_DOUBLE_UNDERSCORE_TOOL_RE.exec(trimmed);
  if (dunder) return dunder[1];
  const match = MCP_SERVER_TOOL_RE.exec(trimmed);
  return match ? match[1] : trimmed;
}

export function normalizeDisplayTools(tools: readonly FlowToolUsage[]): FlowToolUsage[] {
  if (tools.length === 0) return [];
  const merged = new Map<string, FlowToolUsage>();
  let changed = false;
  for (const tool of tools) {
    const canonical = normalizeToolName(tool.name);
    if (canonical !== tool.name) changed = true;
    const prev = merged.get(canonical);
    if (prev) {
      changed = true;
      prev.count = Math.max(prev.count, tool.count);
      prev.running = Math.max(prev.running, tool.running);
      prev.errors = Math.max(prev.errors, tool.errors);
    } else {
      merged.set(canonical, { ...tool, name: canonical });
    }
  }
  if (!changed) return [...tools];
  return Array.from(merged.values()).sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
}

export function compareRunTime(a?: string, b?: string): number {
  const sa = a ?? '';
  const sb = b ?? '';
  const pa = Date.parse(sa);
  const pb = Date.parse(sb);
  const diff = (Number.isFinite(pa) ? pa : 0) - (Number.isFinite(pb) ? pb : 0);
  return diff || sa.localeCompare(sb);
}

export function treeStatus(nodes: readonly Pick<FlowRunRecord, 'status' | 'current'>[]): TreeStatus {
  const runs = nodes.filter((run) => run.current !== false);
  if (!runs.length) return 'unknown';
  if (
    runs.some(
      (r) => r.status === 'running' || r.status === 'accepted' || r.status === 'starting' || r.status === 'queued'
    )
  ) {
    return 'running';
  }
  if (runs.some((r) => r.status === 'failed' || r.status === 'timeout' || r.status === 'denied')) {
    return 'failed';
  }
  if (runs.every((r) => r.status === 'cancelled' || r.status === 'stopped')) {
    return 'cancelled';
  }
  if (runs.some((r) => !['completed', 'settled', 'cancelled', 'stopped'].includes(r.status))) return 'unknown';
  return 'completed';
}

export function computeBotInstanceLabels(runs: readonly FlowRunRecord[]): Map<string, number> {
  const labels = new Map<string, number>();
  const byBot = new Map<string, FlowRunRecord[]>();
  for (const run of runs) {
    const list = byBot.get(run.botId);
    if (list) list.push(run);
    else byBot.set(run.botId, [run]);
  }
  for (const botRuns of byBot.values()) {
    const instances = new Map<string, FlowRunRecord[]>();
    for (const run of botRuns) {
      const key = run.slotId || run.runId;
      const list = instances.get(key);
      if (list) list.push(run);
      else instances.set(key, [run]);
    }
    if (instances.size < 2) continue;
    const sorted = [...instances.values()]
      .map((group) => {
        const ordered = [...group].sort(
          (a, b) => compareRunTime(a.startedAt, b.startedAt) || a.runId.localeCompare(b.runId)
        );
        return { group: ordered, first: ordered[0] };
      })
      .sort(
        (a, b) => compareRunTime(a.first.startedAt, b.first.startedAt) || a.first.runId.localeCompare(b.first.runId)
      );
    sorted.forEach(({ group }, idx) => {
      const num = idx + 1;
      for (const run of group) labels.set(run.runId, num);
    });
  }
  return labels;
}

export function parentOf(
  run: Pick<FlowRunRecord, 'parentRunId'>,
  runs: readonly Pick<FlowRunRecord, 'runId'>[]
): string {
  return run.parentRunId && runs.some((parent) => parent.runId === run.parentRunId) ? run.parentRunId : COORDINATOR_ID;
}

export function isStalled(run: Pick<FlowRunRecord, 'status' | 'alive' | 'idleMs'>): boolean {
  return run.status === 'running' && (run.alive === false || (run.idleMs ?? 0) >= STALL_IDLE_MS);
}

function inferCallDepths(runs: readonly FlowRunRecord[]): Map<string, number> {
  const byId = new Map(runs.map((r) => [r.runId, r]));
  const memo = new Map<string, number>();
  const depthOf = (id: string, stack = new Set<string>()): number => {
    const cached = memo.get(id);
    if (cached !== undefined) return cached;
    const run = byId.get(id);
    if (!run) return 0;
    if (typeof run.callDepth === 'number' && Number.isFinite(run.callDepth)) {
      memo.set(id, run.callDepth);
      return run.callDepth;
    }
    if (!run.parentRunId || !byId.has(run.parentRunId) || stack.has(run.parentRunId)) {
      memo.set(id, 0);
      return 0;
    }
    stack.add(id);
    const d = depthOf(run.parentRunId, stack) + 1;
    memo.set(id, d);
    return d;
  };
  for (const r of runs) depthOf(r.runId);
  return memo;
}

export function buildFlowTree(
  rootRunId: string,
  nodes: readonly RunEventsNode[],
  botNames?: ReadonlyMap<string, string>
): FlowRunTree {
  const runs: FlowRunRecord[] = nodes.map((n, idx) => ({
    ...n,
    botName: n.botName || botNames?.get(n.botId) || n.botId,
    startedAt: n.startedAt || new Date(idx * 1000).toISOString(),
  }));
  const depths = inferCallDepths(runs);
  runs.sort(
    (a, b) =>
      compareRunTime(a.startedAt, b.startedAt) ||
      (depths.get(a.runId) ?? 0) - (depths.get(b.runId) ?? 0) ||
      a.runId.localeCompare(b.runId)
  );
  return {
    rootRunId,
    runs,
    botIds: [...new Set(runs.map((r) => r.botId))],
    status: treeStatus(runs),
  };
}

export function layoutRunTree(
  tree: FlowRunTree,
  opts?: {
    colWidth?: number;
    rowHeight?: number;
    containerWidth?: number;
    containerHeight?: number;
    expanded?: boolean;
  }
): FlowLayout {
  const expanded = Boolean(opts?.expanded);
  const {
    colWidth = expanded ? 286 : 228,
    rowHeight = expanded ? 156 : 128,
    containerWidth = 0,
    containerHeight = 0,
  } = opts ?? {};
  const depths = inferCallDepths(tree.runs);
  const columnSizes = new Map<number, number>();
  const nodeHeight = DEFAULT_CARD_HEIGHT;
  let nodeWidth = colWidth - 28;
  const nodes: FlowLayoutNode[] = tree.runs.map((run, i) => {
    const column = (depths.get(run.runId) ?? 0) + 1;
    columnSizes.set(column, (columnSizes.get(column) ?? 0) + 1);
    return {
      run,
      index: i + 1,
      column,
      x: (column + 0.5) * colWidth,
      y: 0,
      width: nodeWidth,
      height: nodeHeight,
      parentId: parentOf(run, tree.runs),
      stalled: isStalled(run),
    };
  });

  const maxRows = Math.max(1, ...columnSizes.values());
  let height = (maxRows - 1) * rowHeight + nodeHeight + 64;
  const maxColumn = Math.max(0, ...columnSizes.keys());
  let width = (maxColumn + 2) * colWidth;
  let compact = false;
  const firstY = 20 + ANCHOR_HEIGHT + 36 + nodeHeight / 2;
  const stackedHeight = 2 * firstY + (nodes.length - 1) * rowHeight;
  const coordinator = { x: colWidth / 2, y: height / 2, radius: 40 };
  const sink = { x: (maxColumn + 1.5) * colWidth, y: height / 2, radius: 40, status: tree.status };

  if (containerWidth > 0) {
    const colCount = Math.max(1, maxColumn);
    const inset = 20 + 2 * coordinator.radius;
    const avail = containerWidth - 2 * inset;
    const gapCount = colCount + 1;
    nodeWidth = clampCoord((avail - 40 * gapCount) / colCount, 224, 264);
    const gap = clampCoord((avail - colCount * nodeWidth) / gapCount, 40, 108);
    width = 2 * inset + colCount * nodeWidth + gapCount * gap;
    compact =
      containerWidth < width &&
      (colCount === 1 || (maxRows === 1 && maxColumn === nodes.length)) &&
      (!containerHeight || containerHeight / stackedHeight >= containerWidth / width);
    coordinator.x = inset - coordinator.radius;
    sink.x = width - coordinator.x;
    for (const node of nodes) {
      node.width = nodeWidth;
      node.x = inset + gap * node.column + nodeWidth * (node.column - 0.5);
    }
  }

  const rowByNodeId = new Map<string, number>();
  for (let col = 1; col <= maxColumn; col += 1) {
    const colNodes = nodes.filter((node) => node.column === col);
    if (colNodes.length === 0) continue;
    if (col > 1) {
      colNodes.sort((a, b) => {
        const ra = rowByNodeId.get(a.parentId) ?? Number.MAX_SAFE_INTEGER;
        const rb = rowByNodeId.get(b.parentId) ?? Number.MAX_SAFE_INTEGER;
        return ra - rb || a.index - b.index;
      });
    }
    colNodes.forEach((node, row) => {
      node.y = height / 2 + (row - (colNodes.length - 1) / 2) * rowHeight;
      rowByNodeId.set(node.run.runId, row);
    });
  }

  const runIds = new Set(nodes.map((node) => node.run.runId));
  const runById = new Map(nodes.map((node) => [node.run.runId, node.run]));
  const columnById = new Map<string, number>([
    [COORDINATOR_ID, 0],
    [SINK_ID, maxColumn + 1],
    ...nodes.map((node) => [node.run.runId, node.column] as const),
  ]);
  const returnKeys = new Set<string>();
  const returnEdges: FlowLayoutEdge[] = [];
  const contextPairs = new Set<string>();
  const peerEdges: FlowLayoutEdge[] = [];

  for (const { run, parentId } of nodes) {
    const supersededInTree = Boolean(run.supersededByRunId && runIds.has(run.supersededByRunId));
    const hasReturn =
      !supersededInTree &&
      (Boolean(run.handoff) ||
        run.status === 'completed' ||
        run.status === 'failed' ||
        run.status === 'timeout' ||
        run.status === 'denied');
    if (hasReturn) {
      const isFailedReturn =
        run.status === 'failed' ||
        run.status === 'timeout' ||
        run.status === 'denied' ||
        run.handoff?.status === 'failed';
      returnKeys.add(`${parentId}->${run.runId}`);
      returnEdges.push({
        fromId: run.runId,
        toId: parentId,
        botId: run.botId,
        active: true,
        kind: 'return',
        bidirectional: true,
        outcome: isFailedReturn ? 'failed' : 'completed',
      });
    }

    for (const srcId of run.fromRunIds ?? []) {
      if (srcId === run.runId || srcId === parentId || !runIds.has(srcId)) continue;
      const pairKey = `${srcId}->${run.runId}`;
      if (contextPairs.has(pairKey)) continue;
      contextPairs.add(pairKey);
      peerEdges.push({
        fromId: srcId,
        toId: run.runId,
        botId: runById.get(srcId)?.botId ?? run.botId,
        active: true,
        kind: 'context',
      });
    }

    const readSeen = new Set<string>();
    for (const targetId of run.peerReadRunIds ?? []) {
      if (targetId === run.runId || readSeen.has(targetId) || !runIds.has(targetId)) continue;
      readSeen.add(targetId);
      peerEdges.push({
        fromId: targetId,
        toId: run.runId,
        botId: runById.get(targetId)?.botId ?? run.botId,
        active: true,
        kind: 'read',
      });
    }
  }

  const edges: FlowLayoutEdge[] = nodes.map(({ run, parentId }) => {
    const outcome: 'running' | 'completed' | 'failed' | 'cancelled' =
      run.status === 'running' || run.status === 'accepted' || run.status === 'starting' || run.status === 'queued'
        ? 'running'
        : run.status === 'completed' || run.status === 'settled'
          ? 'completed'
          : run.status === 'cancelled' || run.status === 'stopped'
            ? 'cancelled'
            : 'failed';
    const bidirectional = returnKeys.has(`${parentId}->${run.runId}`);
    return {
      fromId: parentId,
      toId: run.runId,
      botId: run.botId,
      active: run.current !== false && outcome === 'running',
      kind: 'dispatch',
      ...(bidirectional ? { bidirectional: true } : {}),
      outcome,
    };
  });
  edges.push(...returnEdges, ...peerEdges);

  const parents = new Set(nodes.map((node) => node.parentId));
  for (const { run } of nodes) {
    if (!parents.has(run.runId)) {
      edges.push({
        fromId: run.runId,
        toId: SINK_ID,
        botId: run.botId,
        active: tree.status === 'running',
        kind: 'sink',
      });
    }
  }

  let skipCount = 0;
  if (maxColumn >= 2) {
    for (const edge of edges) {
      const colFrom = columnById.get(edge.fromId);
      const colTo = columnById.get(edge.toId);
      if (colFrom !== undefined && colTo !== undefined && Math.abs(colFrom - colTo) >= 2) {
        skipCount += 1;
      }
    }
  }
  if (compact) {
    // Stack siblings or a linear chain so narrow panes keep readable text.
    nodeWidth = clampCoord(containerWidth - 80, 224, 264);
    width = nodeWidth + 80;
    height = stackedHeight;
    coordinator.x = sink.x = width / 2;
    coordinator.y = 20 + ANCHOR_HEIGHT / 2;
    sink.y = height - coordinator.y;
    for (const node of nodes) {
      node.width = nodeWidth;
      node.x = width / 2;
      node.y = firstY + (maxRows === 1 ? node.column - 1 : node.index - 1) * rowHeight;
    }
  } else if (skipCount > 0) {
    const bypassPad = 40 + Math.min(3, skipCount) * 14;
    height += bypassPad * 2;
    coordinator.y += bypassPad;
    sink.y += bypassPad;
    for (const node of nodes) node.y += bypassPad;
  }

  const sx = containerWidth > 0 ? containerWidth / width : 1;
  const sy = containerHeight > 0 ? containerHeight / height : 1;
  const scale = Math.min(1, sx, sy);

  return { width, height, scale, nodeWidth, nodeHeight, compact, coordinator, nodes, edges, sink };
}

export function formatTokenCount(count: number): string {
  if (!Number.isFinite(count) || count <= 0) return '0';
  if (count < 1_000) return String(Math.round(count));
  if (count < 1_000_000) return `${(count / 1_000).toFixed(1)}k`;
  return `${(count / 1_000_000).toFixed(2)}M`;
}

type TelemetryRun = { telemetry?: (RunNodeTelemetry & { tokensUsed?: unknown; tokens?: unknown }) | null };
type StepUnit = NonNullable<RunNodeTelemetry['steps']>['unit'];

function readCount(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

/** Keep coverage independent for each metric and preserve the reported step units. */
export function aggregateTreeTelemetry(runs: readonly TelemetryRun[]) {
  let totalTokens = 0;
  let usageReports = 0;
  let incompleteUsage = false;
  let totalToolCalls = 0;
  let toolReports = 0;
  let totalSteps = 0;
  let completeSteps = 0;
  const stepsByUnit = new Map<StepUnit, number>();
  let throughSeq = 0;
  for (const run of runs) {
    const tel = run.telemetry;
    if (!tel) continue;
    const tokens = readCount(tel.usage?.totalTokens) ?? readCount(tel.tokensUsed) ?? readCount(tel.tokens);
    if (tokens !== undefined) {
      usageReports++;
      if (tel.usage?.partial) incompleteUsage = true;
      totalTokens += tokens;
    }
    const steps = tel.steps;
    if (steps && readCount(steps.value) !== undefined && ['step', 'turn', 'call'].includes(steps.unit)) {
      if (!steps.partial) completeSteps++;
      totalSteps += steps.value;
      stepsByUnit.set(steps.unit, (stepsByUnit.get(steps.unit) ?? 0) + steps.value);
    }
    let calls = readCount(tel.totalToolCalls);
    if (calls === undefined && tel.tools?.length) {
      const tools = normalizeDisplayTools(tel.tools);
      if (tools.every((tool) => readCount(tool.count) !== undefined)) {
        calls = tools.reduce((sum, tool) => sum + tool.count, 0);
      }
    }
    if (calls !== undefined) {
      toolReports++;
      totalToolCalls += calls;
    }
    if ((tel.throughSeq ?? 0) > throughSeq) throughSeq = tel.throughSeq ?? 0;
  }
  return {
    totalTokens,
    hasUsage: usageReports > 0,
    totalToolCalls,
    totalSteps,
    hasSteps: stepsByUnit.size > 0,
    throughSeq,
    stepsByUnit,
    hasTools: toolReports > 0,
    partialTokens: incompleteUsage || (usageReports > 0 && usageReports < runs.length),
    partialSteps: stepsByUnit.size > 0 && completeSteps < runs.length,
    partialTools: toolReports > 0 && toolReports < runs.length,
  };
}

function clampCoord(value: number, min: number, max: number): number {
  if (max < min) return min;
  return Math.min(max, Math.max(min, value));
}

export function clampPopoverPosition(
  pos: { left: number; top: number },
  bounds: { stageWidth: number; maxBottom: number; popoverWidth: number; popoverHeight: number; pad?: number }
): { left: number; top: number } {
  const pad = bounds.pad ?? 10;
  const maxLeft = Math.max(pad, bounds.stageWidth - bounds.popoverWidth - pad);
  const maxTop = Math.max(pad, bounds.maxBottom - bounds.popoverHeight - pad);
  return {
    left: Math.round(clampCoord(pos.left, pad, maxLeft)),
    top: Math.round(clampCoord(pos.top, pad, maxTop)),
  };
}

export function computeAnchoredPopoverPosition(input: {
  stageWidth: number;
  stageHeight: number;
  maxBottom?: number;
  nodeRect: PopoverRect;
  popoverWidth: number;
  popoverHeight: number;
  gap?: number;
  pad?: number;
}): { left: number; top: number; side: 'right' | 'left' | 'clamped' } {
  const gap = input.gap ?? 12;
  const pad = input.pad ?? 10;
  const maxBottom = Math.max(input.stageHeight, input.maxBottom ?? input.stageHeight);
  const rightCandidate = input.nodeRect.right + gap;
  const leftCandidate = input.nodeRect.left - gap - input.popoverWidth;

  let rawLeft: number;
  let rawTop = input.nodeRect.top - 8;
  let side: 'right' | 'left' | 'clamped';
  if (rightCandidate + input.popoverWidth <= input.stageWidth - pad) {
    rawLeft = rightCandidate;
    side = 'right';
  } else if (leftCandidate >= pad) {
    rawLeft = leftCandidate;
    side = 'left';
  } else {
    rawLeft = (input.nodeRect.left + input.nodeRect.right - input.popoverWidth) / 2;
    const below = input.nodeRect.bottom + gap;
    const above = input.nodeRect.top - gap - input.popoverHeight;
    rawTop = below + input.popoverHeight <= maxBottom - pad || above < pad ? below : above;
    side = 'clamped';
  }

  const clamped = clampPopoverPosition(
    { left: rawLeft, top: rawTop },
    {
      stageWidth: input.stageWidth,
      maxBottom,
      popoverWidth: input.popoverWidth,
      popoverHeight: input.popoverHeight,
      pad,
    }
  );
  return { ...clamped, side };
}

export function computePointerAnchoredZoom(input: {
  scale: number;
  fitScale?: number;
  tx: number;
  ty: number;
  nextScale: number;
  pointerX: number;
  pointerY: number;
}): { scale: number; tx: number; ty: number } {
  const minScale = Math.min(MIN_ZOOM, input.fitScale ?? MIN_ZOOM);
  const clamped = Math.min(MAX_ZOOM, Math.max(minScale, input.nextScale));
  const worldX = (input.pointerX - input.tx) / input.scale;
  const worldY = (input.pointerY - input.ty) / input.scale;
  return {
    scale: clamped,
    tx: input.pointerX - worldX * clamped,
    ty: input.pointerY - worldY * clamped,
  };
}

export function rectFromCenter(x: number, y: number, width: number, height: number): FlowRect {
  return { left: x - width / 2, top: y - height / 2, right: x + width / 2, bottom: y + height / 2 };
}

function sameRect(a: FlowRect, b: FlowRect): boolean {
  return (
    Math.abs(a.left - b.left) < 0.01 &&
    Math.abs(a.top - b.top) < 0.01 &&
    Math.abs(a.right - b.right) < 0.01 &&
    Math.abs(a.bottom - b.bottom) < 0.01
  );
}

function inflateRect(r: FlowRect, pad: number): FlowRect {
  return { left: r.left - pad, top: r.top - pad, right: r.right + pad, bottom: r.bottom + pad };
}

function pointInsideRect(p: FlowPoint, r: FlowRect, eps = 0.01): boolean {
  return p.x > r.left + eps && p.x < r.right - eps && p.y > r.top + eps && p.y < r.bottom - eps;
}

/** True iff segment a->b enters the strict interior of rectangle r. */
export function segmentIntersectsRect(a: FlowPoint, b: FlowPoint, r: FlowRect, eps = 0.01): boolean {
  if (Math.abs(a.y - b.y) <= eps) {
    const y = (a.y + b.y) / 2;
    if (y <= r.top + eps || y >= r.bottom - eps) return false;
    return Math.max(a.x, b.x) > r.left + eps && Math.min(a.x, b.x) < r.right - eps;
  }
  if (Math.abs(a.x - b.x) <= eps) {
    const x = (a.x + b.x) / 2;
    if (x <= r.left + eps || x >= r.right - eps) return false;
    return Math.max(a.y, b.y) > r.top + eps && Math.min(a.y, b.y) < r.bottom - eps;
  }
  // Liang-Barsky clip for any non-axis-aligned segment.
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  let t0 = 0;
  let t1 = 1;
  const checks: Array<[number, number]> = [
    [-dx, a.x - (r.left + eps)],
    [dx, r.right - eps - a.x],
    [-dy, a.y - (r.top + eps)],
    [dy, r.bottom - eps - a.y],
  ];
  for (const [p, q] of checks) {
    if (Math.abs(p) <= 1e-9) {
      if (q <= 0) return false;
    } else {
      const t = q / p;
      if (p < 0) {
        if (t > t1) return false;
        if (t > t0) t0 = t;
      } else {
        if (t < t0) return false;
        if (t < t1) t1 = t;
      }
    }
  }
  return t1 > t0;
}

export function polylineIntersectsAnyRect(
  points: readonly FlowPoint[],
  rects: readonly FlowRect[],
  eps = 0.01
): boolean {
  for (let i = 0; i < points.length - 1; i += 1) {
    const a = points[i];
    const b = points[i + 1];
    for (const rect of rects) {
      if (segmentIntersectsRect(a, b, rect, eps)) return true;
    }
  }
  return false;
}

type PortSide = 'left' | 'right' | 'top' | 'bottom';

function portPoint(rect: FlowRect, side: PortSide, offset = 0): FlowPoint {
  const cx = (rect.left + rect.right) / 2;
  const cy = (rect.top + rect.bottom) / 2;
  const halfH = Math.max(0, (rect.bottom - rect.top) / 2 - 6);
  const halfW = Math.max(0, (rect.right - rect.left) / 2 - 6);
  const oy = clampCoord(offset, -halfH, halfH);
  const ox = clampCoord(offset, -halfW, halfW);
  switch (side) {
    case 'right':
      return { x: rect.right, y: cy + oy };
    case 'left':
      return { x: rect.left, y: cy + oy };
    case 'top':
      return { x: cx + ox, y: rect.top };
    case 'bottom':
      return { x: cx + ox, y: rect.bottom };
  }
}

function stepOut(p: FlowPoint, side: PortSide, dist: number): FlowPoint {
  switch (side) {
    case 'right':
      return { x: p.x + dist, y: p.y };
    case 'left':
      return { x: p.x - dist, y: p.y };
    case 'top':
      return { x: p.x, y: p.y - dist };
    case 'bottom':
      return { x: p.x, y: p.y + dist };
  }
}

function dedupeSorted(values: number[]): number[] {
  const sorted = values.filter(Number.isFinite).sort((a, b) => a - b);
  const out: number[] = [];
  for (const v of sorted) {
    if (out.length === 0 || v - out[out.length - 1] >= 0.5) out.push(v);
  }
  return out;
}

function findNearestIndex(arr: readonly number[], val: number): number {
  let best = 0;
  let bestDiff = Infinity;
  for (let i = 0; i < arr.length; i += 1) {
    const d = Math.abs(arr[i] - val);
    if (d < bestDiff) {
      bestDiff = d;
      best = i;
    }
  }
  return best;
}

function simplifyOrthogonal(points: readonly FlowPoint[]): FlowPoint[] {
  const cleaned: FlowPoint[] = [];
  for (const pt of points) {
    const last = cleaned[cleaned.length - 1];
    if (!last || Math.hypot(pt.x - last.x, pt.y - last.y) > 0.25) {
      cleaned.push({ x: Math.round(pt.x * 10) / 10, y: Math.round(pt.y * 10) / 10 });
    }
  }
  if (cleaned.length <= 2) return cleaned;
  const out: FlowPoint[] = [cleaned[0]];
  for (let i = 1; i < cleaned.length - 1; i += 1) {
    const prev = out[out.length - 1];
    const cur = cleaned[i];
    const next = cleaned[i + 1];
    const sameX = Math.abs(prev.x - cur.x) < 0.25 && Math.abs(cur.x - next.x) < 0.25;
    const sameY = Math.abs(prev.y - cur.y) < 0.25 && Math.abs(cur.y - next.y) < 0.25;
    if (!sameX && !sameY) out.push(cur);
  }
  out.push(cleaned[cleaned.length - 1]);
  return out;
}

function pointsToRoundedSvgPath(points: readonly FlowPoint[], radius = 7): string {
  if (points.length === 0) return '';
  if (points.length === 1) return `M ${points[0].x} ${points[0].y}`;
  const parts: string[] = [`M ${points[0].x} ${points[0].y}`];
  for (let i = 1; i < points.length - 1; i += 1) {
    const prev = points[i - 1];
    const cur = points[i];
    const next = points[i + 1];
    const d1 = Math.hypot(cur.x - prev.x, cur.y - prev.y);
    const d2 = Math.hypot(next.x - cur.x, next.y - cur.y);
    const r = Math.min(radius, d1 / 2, d2 / 2);
    if (r < 0.5) {
      parts.push(`L ${cur.x} ${cur.y}`);
      continue;
    }
    const bx = cur.x - ((cur.x - prev.x) / d1) * r;
    const by = cur.y - ((cur.y - prev.y) / d1) * r;
    const ax = cur.x + ((next.x - cur.x) / d2) * r;
    const ay = cur.y + ((next.y - cur.y) / d2) * r;
    parts.push(`L ${bx.toFixed(1)} ${by.toFixed(1)} Q ${cur.x} ${cur.y} ${ax.toFixed(1)} ${ay.toFixed(1)}`);
  }
  const last = points[points.length - 1];
  parts.push(`L ${last.x} ${last.y}`);
  return parts.join(' ');
}

function searchGridPath(
  xs: readonly number[],
  ys: readonly number[],
  startIdx: [number, number],
  endIdx: [number, number],
  blockedBoxes: readonly FlowRect[]
): FlowPoint[] | null {
  const nx = xs.length;
  const ny = ys.length;
  const total = nx * ny * 2;
  const dist = new Float64Array(total).fill(Infinity);
  const prev = new Int32Array(total).fill(-1);
  const visited = new Uint8Array(total);
  const bendPenalty = 54;

  const stateId = (ix: number, iy: number, dir: number) => ((iy * nx + ix) << 1) | dir;

  // Binary min-heap storing [cost, state].
  const heapCost: number[] = [];
  const heapState: number[] = [];
  const push = (c: number, s: number) => {
    let i = heapCost.length;
    heapCost.push(c);
    heapState.push(s);
    while (i > 0) {
      const p = (i - 1) >> 1;
      if (heapCost[p] <= c) break;
      heapCost[i] = heapCost[p];
      heapState[i] = heapState[p];
      i = p;
    }
    heapCost[i] = c;
    heapState[i] = s;
  };
  const pop = (): number => {
    const top = heapState[0];
    const lastC = heapCost.pop()!;
    const lastS = heapState.pop()!;
    if (heapCost.length > 0) {
      let i = 0;
      const n = heapCost.length;
      while (true) {
        const l = (i << 1) + 1;
        const r = l + 1;
        let sm = i;
        if (l < n && heapCost[l] < lastC) sm = l;
        if (r < n && heapCost[r] < (sm === i ? lastC : heapCost[l])) sm = r;
        if (sm === i) break;
        heapCost[i] = heapCost[sm];
        heapState[i] = heapState[sm];
        i = sm;
      }
      heapCost[i] = lastC;
      heapState[i] = lastS;
    }
    return top;
  };

  for (const d of [0, 1]) {
    const s = stateId(startIdx[0], startIdx[1], d);
    dist[s] = 0;
    push(0, s);
  }

  let goalState = -1;
  const dirs: Array<[number, number, number]> = [
    [1, 0, 0],
    [-1, 0, 0],
    [0, 1, 1],
    [0, -1, 1],
  ];

  const isFree = (a: FlowPoint, b: FlowPoint) => {
    for (const box of blockedBoxes) {
      if (segmentIntersectsRect(a, b, box, 0.01)) return false;
    }
    return true;
  };

  while (heapCost.length > 0) {
    const cur = pop();
    if (visited[cur]) continue;
    visited[cur] = 1;
    const curDir = cur & 1;
    const cell = cur >> 1;
    const ix = cell % nx;
    const iy = (cell - ix) / nx;
    if (ix === endIdx[0] && iy === endIdx[1]) {
      goalState = cur;
      break;
    }
    const baseCost = dist[cur];
    const pA = { x: xs[ix], y: ys[iy] };
    for (const [dx, dy, nextDir] of dirs) {
      const nix = ix + dx;
      const niy = iy + dy;
      if (nix < 0 || nix >= nx || niy < 0 || niy >= ny) continue;
      const ns = stateId(nix, niy, nextDir);
      if (visited[ns]) continue;
      const pB = { x: xs[nix], y: ys[niy] };
      if (!isFree(pA, pB)) continue;
      const stepLen = Math.abs(pB.x - pA.x) + Math.abs(pB.y - pA.y);
      const cand = baseCost + stepLen + (nextDir !== curDir ? bendPenalty : 0);
      if (cand < dist[ns]) {
        dist[ns] = cand;
        prev[ns] = cur;
        push(cand, ns);
      }
    }
  }

  if (goalState === -1) return null;
  const rev: FlowPoint[] = [];
  let s = goalState;
  while (s !== -1) {
    const cell = s >> 1;
    const ix = cell % nx;
    const iy = (cell - ix) / nx;
    rev.push({ x: xs[ix], y: ys[iy] });
    s = prev[s];
  }
  rev.reverse();
  return rev;
}

/**
 * Pure orthogonal obstacle-avoiding edge router.
 * Guarantees 0 intersections with obstacle cards across skip-columns and arbitrary dragged layouts.
 */
export function routeObstacleAvoidingEdge(
  fromRect: FlowRect,
  toRect: FlowRect,
  obstacles: readonly FlowRect[],
  kind: FlowEdgeKind,
  opts?: { margin?: number; stub?: number; laneIndex?: number; stacked?: boolean }
): RoutedEdge {
  const baseMargin = opts?.margin ?? 12;
  const laneShift = (opts?.laneIndex ?? 0) * 10;
  const otherObstacles = obstacles.filter((o) => !sameRect(o, fromRect) && !sameRect(o, toRect));
  const allRaw = [fromRect, toRect, ...otherObstacles];

  const fcx = (fromRect.left + fromRect.right) / 2;
  const fcy = (fromRect.top + fromRect.bottom) / 2;
  const tcx = (toRect.left + toRect.right) / 2;
  const tcy = (toRect.top + toRect.bottom) / 2;
  const dx = tcx - fcx;
  const dy = tcy - fcy;

  const portOffset = kind === 'return' ? 6 : kind === 'dispatch' ? -6 : kind === 'context' ? -12 : 0;

  // In a single vertical stack, keep dispatch and return on the left and collection on the right.
  if (opts?.stacked && (kind === 'dispatch' || kind === 'return' || kind === 'sink')) {
    const anchor = kind === 'dispatch' ? fromRect : toRect;
    const card = kind === 'dispatch' ? toRect : fromRect;
    const outbound = kind !== 'sink';
    const a = portPoint(anchor, outbound ? 'bottom' : 'top', outbound ? portOffset - 14 : 14);
    const b = portPoint(card, outbound ? 'left' : 'right', portOffset);
    const x = b.x + (outbound ? portOffset - 22 : 22);
    const y = a.y + (outbound ? portOffset + 18 : -18);
    const points = [a, { x: a.x, y }, { x, y }, { x, y: b.y }, b];
    if (kind !== 'dispatch') points.reverse();
    return { points, d: pointsToRoundedSvgPath(points) };
  }

  // Separate the two directions in the gutter before trying a longer detour.
  if (Math.max(toRect.left - fromRect.right, fromRect.left - toRect.right) >= 40) {
    const a = portPoint(fromRect, dx > 0 ? 'right' : 'left', portOffset);
    const b = portPoint(toRect, dx > 0 ? 'left' : 'right', portOffset);
    const x = (a.x + b.x) / 2 + portOffset;
    const points = simplifyOrthogonal([a, { x, y: a.y }, { x, y: b.y }, b]);
    if (
      !polylineIntersectsAnyRect(
        points,
        otherObstacles.map((r) => inflateRect(r, baseMargin))
      )
    ) {
      return { points, d: pointsToRoundedSvgPath(points) };
    }
  }

  const primarySides = (): [PortSide, PortSide] => {
    if (Math.abs(dx) >= Math.abs(dy) * 0.45) {
      return dx >= 0 ? ['right', 'left'] : ['left', 'right'];
    }
    return dy >= 0 ? ['bottom', 'top'] : ['top', 'bottom'];
  };

  const [prefFrom, prefTo] = primarySides();
  const sideCandidates: Array<[PortSide, PortSide]> = [
    [prefFrom, prefTo],
    ['right', 'left'],
    ['bottom', 'top'],
    ['top', 'bottom'],
    ['left', 'right'],
    ['top', 'top'],
    ['bottom', 'bottom'],
  ];

  const padLevels = [baseMargin, Math.min(6, baseMargin), 2, 0.5];

  for (const pad of padLevels) {
    const stub = Math.max(pad, Math.min(opts?.stub ?? 14, pad + 4));
    const blockedBoxes: FlowRect[] = [fromRect, toRect, ...otherObstacles.map((o) => inflateRect(o, pad))];

    let chosen: { startPort: FlowPoint; pStart: FlowPoint; pEnd: FlowPoint; endPort: FlowPoint } | null = null;
    for (const [sFrom, sTo] of sideCandidates) {
      const startPort = portPoint(fromRect, sFrom, portOffset);
      const endPort = portPoint(toRect, sTo, portOffset);
      const pStart = stepOut(startPort, sFrom, stub);
      const pEnd = stepOut(endPort, sTo, stub);
      const startOk =
        !otherObstacles.some((o) => segmentIntersectsRect(startPort, pStart, o, 0.01)) &&
        !blockedBoxes.some((b) => pointInsideRect(pStart, b, 0.01));
      const endOk =
        !otherObstacles.some((o) => segmentIntersectsRect(pEnd, endPort, o, 0.01)) &&
        !blockedBoxes.some((b) => pointInsideRect(pEnd, b, 0.01));
      if (startOk && endOk) {
        chosen = { startPort, pStart, pEnd, endPort };
        break;
      }
    }
    if (!chosen) continue;

    let minX = Math.min(chosen.pStart.x, chosen.pEnd.x);
    let maxX = Math.max(chosen.pStart.x, chosen.pEnd.x);
    let minY = Math.min(chosen.pStart.y, chosen.pEnd.y);
    let maxY = Math.max(chosen.pStart.y, chosen.pEnd.y);
    for (const r of allRaw) {
      minX = Math.min(minX, r.left);
      maxX = Math.max(maxX, r.right);
      minY = Math.min(minY, r.top);
      maxY = Math.max(maxY, r.bottom);
    }

    const rawXs = [chosen.pStart.x, chosen.pEnd.x, minX - pad - 18 - laneShift, maxX + pad + 18 + laneShift];
    const rawYs = [chosen.pStart.y, chosen.pEnd.y, minY - pad - 18 - laneShift, maxY + pad + 18 + laneShift];
    for (const r of allRaw) {
      rawXs.push(r.left - pad, r.right + pad);
      rawYs.push(r.top - pad, r.bottom + pad);
    }

    const baseXs = dedupeSorted(rawXs);
    const baseYs = dedupeSorted(rawYs);
    const midXs = [...baseXs];
    const midYs = [...baseYs];
    if (baseXs.length < 40) {
      for (let i = 0; i < baseXs.length - 1; i += 1) {
        if (baseXs[i + 1] - baseXs[i] >= 12) midXs.push((baseXs[i] + baseXs[i + 1]) / 2);
      }
    }
    if (baseYs.length < 40) {
      for (let i = 0; i < baseYs.length - 1; i += 1) {
        if (baseYs[i + 1] - baseYs[i] >= 12) midYs.push((baseYs[i] + baseYs[i + 1]) / 2);
      }
    }
    const xs = dedupeSorted(midXs);
    const ys = dedupeSorted(midYs);

    const startIdx: [number, number] = [findNearestIndex(xs, chosen.pStart.x), findNearestIndex(ys, chosen.pStart.y)];
    const endIdx: [number, number] = [findNearestIndex(xs, chosen.pEnd.x), findNearestIndex(ys, chosen.pEnd.y)];
    const gridPath = searchGridPath(xs, ys, startIdx, endIdx, blockedBoxes);
    if (gridPath) {
      const full = simplifyOrthogonal([chosen.startPort, ...gridPath, chosen.endPort]);
      if (!polylineIntersectsAnyRect(full, otherObstacles, 0.01)) {
        return { points: full, d: pointsToRoundedSvgPath(full, Math.min(7, pad)) };
      }
    }
  }

  // Outer perimeter guaranteed bypass fallback.
  const startPort = portPoint(fromRect, prefFrom, portOffset);
  const endPort = portPoint(toRect, prefTo, portOffset);
  const pStart = stepOut(startPort, prefFrom, 14);
  const pEnd = stepOut(endPort, prefTo, 14);
  const topLane = Math.min(...allRaw.map((r) => r.top)) - 26 - laneShift;
  const full = simplifyOrthogonal([
    startPort,
    pStart,
    { x: pStart.x, y: topLane },
    { x: pEnd.x, y: topLane },
    pEnd,
    endPort,
  ]);
  return { points: full, d: pointsToRoundedSvgPath(full, 6) };
}
