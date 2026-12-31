import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Button, Input, Select } from '@arco-design/web-react';
import { Close, Refresh } from '@icon-park/react';
import { BotAvatar } from '../Avatar';
import type {
  Bot,
  DirectSnapshotData,
  Group,
  ReplaceRunData,
  RunEventsData,
  RunEventsNode,
  RunEventItem,
} from '../types';
import { useWords } from '../words';
import {
  ANCHOR_HEIGHT,
  COORDINATOR_ID,
  SINK_ID,
  aggregateTreeTelemetry,
  buildFlowTree,
  computeAnchoredPopoverPosition,
  computeBotInstanceLabels,
  computePointerAnchoredZoom,
  formatTokenCount,
  layoutRunTree,
  normalizeDisplayTools,
  rectFromCenter,
  routeObstacleAvoidingEdge,
  type FlowEdgeKind,
  type FlowRect,
} from './flowLayout';
import { callReview } from './reviewApi';
import css from './ReviewDrawer.module.css';

type Props = {
  group?: Group;
  directTurnId?: string;
  directSnapshot?: DirectSnapshotData | null;
  onRefreshDirect?: () => void;
  bots: Bot[];
  turnId?: string;
  rootRunId?: string;
  running: boolean;
  highlightedRunId?: string;
  viewEpoch: number;
  onLocateMessage: (runId: string) => void;
  onInspectChanges: (runId: string) => void;
  onReplaced?: () => void;
};

const EDGE_STYLE: Record<FlowEdgeKind, { stroke: string; dash?: string; width: number }> = {
  dispatch: { stroke: 'var(--primary)', width: 1.6 },
  return: { stroke: 'var(--success)', dash: '5 4', width: 1.5 },
  context: { stroke: 'var(--info, var(--primary))', dash: '3 4', width: 1.4 },
  read: { stroke: 'var(--success)', dash: '2 3', width: 1.4 },
  sink: { stroke: 'var(--text-secondary)', width: 1.3 },
};

const topologyWords = {
  zh: {
    missing: '未采集',
    partial: '部分',
    steps: '步骤',
    turn: '轮',
    call: '次调用',
    queued: '排队中',
    accepted: '已接收',
    starting: '启动中',
    cancelled: '已取消',
    timeout: '已超时',
    denied: '已拒绝',
    unknown: '待核实',
    failed: '失败',
  },
  en: {
    missing: 'No data',
    partial: 'Partial',
    steps: 'Steps',
    turn: 'turns',
    call: 'calls',
    queued: 'Queued',
    accepted: 'Accepted',
    starting: 'Starting',
    cancelled: 'Cancelled',
    timeout: 'Timed out',
    denied: 'Denied',
    unknown: 'Unknown',
    failed: 'Failed',
  },
};

export function TopologyTab({
  group,
  directTurnId,
  directSnapshot,
  onRefreshDirect,
  bots,
  turnId,
  rootRunId,
  running,
  highlightedRunId,
  viewEpoch,
  onLocateMessage,
  onInspectChanges,
  onReplaced,
}: Props) {
  const t = useWords();
  const labels = topologyWords[useTranslation().i18n.language?.startsWith('zh') ? 'zh' : 'en'];
  const statuses: Record<string, string> = {
    running: t.running,
    completed: t.done,
    settled: t.done,
    stopped: t.stopped,
    stopping: t.stopping,
    queued: labels.queued,
    accepted: labels.accepted,
    starting: labels.starting,
    cancelled: labels.cancelled,
    timeout: labels.timeout,
    denied: labels.denied,
    failed: labels.failed,
  };
  const statusLabel = (status: string) => (Object.hasOwn(statuses, status) ? statuses[status] : labels.unknown);
  const stageRef = useRef<HTMLDivElement>(null);
  const [stageSize, setStageSize] = useState({ width: 460, height: 360 });
  const [nodes, setNodes] = useState<RunEventsNode[]>([]);
  const [eventsByRun, setEventsByRun] = useState<Record<string, RunEventItem[]>>({});
  const [disconnected, setDisconnected] = useState(false);
  const [transform, setTransform] = useState<{ scale?: number; tx: number; ty: number }>({ tx: 0, ty: 0 });
  const [dragOffsets, setDragOffsets] = useState<Record<string, { dx: number; dy: number }>>({});
  const [selectedRunId, setSelectedRunId] = useState<string | null>(null);
  const [toolsExpanded, setToolsExpanded] = useState(false);
  const [showFullOutput, setShowFullOutput] = useState(false);
  const [replaceOpen, setReplaceOpen] = useState(false);
  const [replaceBotId, setReplaceBotId] = useState('');
  const [revisedTask, setRevisedTask] = useState('');
  const [replacingRunId, setReplacingRunId] = useState<string | null>(null);
  const visibleReplaceId = useRef<string | null>(null);
  const [replaceFeedback, setReplaceFeedback] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null);

  const afterSeqRef = useRef<Record<string, number>>({});
  const refreshDirect = useRef(onRefreshDirect);
  refreshDirect.current = onRefreshDirect;
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const suppressClickRunId = useRef<string | null>(null);
  const dragState = useRef<
    | { mode: 'pan'; startX: number; startY: number; origTx: number; origTy: number }
    | { mode: 'node'; runId: string; startX: number; startY: number; origDx: number; origDy: number; moved: boolean }
    | null
  >(null);

  const clearDrag = useCallback(() => {
    const d = dragState.current;
    if (d?.mode === 'node' && d.moved) {
      suppressClickRunId.current = d.runId;
      setTimeout(() => {
        if (suppressClickRunId.current === d.runId) suppressClickRunId.current = null;
      }, 0);
    }
    dragState.current = null;
  }, []);

  const botMap = useMemo(() => new Map(bots.map((b) => [b.id, b])), [bots]);
  const botNames = useMemo(() => new Map(bots.map((b) => [b.id, b.name])), [bots]);
  const groupMembers = useMemo(() => {
    if (!group) return [];
    return Array.from(new Set([group.ownerId, ...group.memberIds].filter(Boolean)))
      .map((id) => botMap.get(id))
      .filter((b): b is Bot => Boolean(b));
  }, [botMap, group]);

  useLayoutEffect(() => {
    dragState.current = null;
    suppressClickRunId.current = null;
    triggerRef.current = null;
    setNodes([]);
    setEventsByRun({});
    setDisconnected(false);
    setSelectedRunId(null);
    setReplacingRunId(null);
    visibleReplaceId.current = null;
    setDragOffsets({});
    setTransform({ tx: 0, ty: 0 });
    return () => {
      // Invalidate outstanding reads even when switching turns within the same view epoch.
      afterSeqRef.current = {};
    };
  }, [directTurnId, group?.id, rootRunId, turnId, viewEpoch]);

  useEffect(() => {
    const onEnd = () => {
      if (dragState.current) clearDrag();
    };
    window.addEventListener('pointerup', onEnd);
    window.addEventListener('pointercancel', onEnd);
    window.addEventListener('blur', onEnd);
    return () => {
      window.removeEventListener('pointerup', onEnd);
      window.removeEventListener('pointercancel', onEnd);
      window.removeEventListener('blur', onEnd);
    };
  }, [clearDrag]);

  const pollEvents = useCallback(async () => {
    if (directTurnId || !group?.id) {
      if (directTurnId) refreshDirect.current?.();
      return;
    }
    if (!rootRunId) return;
    const cursors = afterSeqRef.current;
    const res = await callReview<RunEventsData>('runEvents', {
      rootRunId,
      groupId: group.id,
      ...(turnId ? { turnId } : {}),
      afterSeqByRun: { ...cursors },
      limit: 120,
    });
    if (afterSeqRef.current !== cursors) return;
    if (res.ok === false) {
      setDisconnected(true);
      return;
    }
    if (res.data.rootRunId !== rootRunId || res.data.groupId !== group.id || (turnId && res.data.turnId !== turnId))
      return;
    setDisconnected(false);
    // Advance each stream cursor strictly from its own nextSeq.
    for (const stream of res.data.streams) {
      const prevSeq = cursors[stream.runId] ?? 0;
      if (stream.nextSeq > prevSeq) {
        cursors[stream.runId] = stream.nextSeq;
      }
    }
    setNodes((prev) => {
      const byId = new Map(prev.map((n) => [n.runId, n]));
      for (const n of res.data.nodes) {
        const old = byId.get(n.runId);
        byId.set(n.runId, old ? { ...old, ...n } : n);
      }
      return Array.from(byId.values());
    });
    if (res.data.streams.some((s) => s.events.length > 0)) {
      setEventsByRun((prev) => {
        const next = { ...prev };
        for (const stream of res.data.streams) {
          if (!stream.events.length) continue;
          const existing = next[stream.runId] ?? [];
          const seen = new Set(existing.map((e) => e.seq));
          const merged = [...existing, ...stream.events.filter((e) => !seen.has(e.seq))];
          next[stream.runId] = merged.slice(-200);
        }
        return next;
      });
    }
  }, [directTurnId, group?.id, rootRunId, turnId]);

  const staleDirect = Boolean(directTurnId && directSnapshot && directSnapshot.turn.directTurnId !== directTurnId);
  useEffect(() => {
    if (directTurnId) {
      if (staleDirect) refreshDirect.current?.();
      if (!running) return;
      const interval = setInterval(() => {
        refreshDirect.current?.();
      }, 2500);
      return () => clearInterval(interval);
    }
    if (!rootRunId || !group?.id) return;
    void pollEvents();
    const interval = setInterval(
      () => {
        void pollEvents();
      },
      running ? 2500 : 4000
    );
    return () => clearInterval(interval);
  }, [directTurnId, group?.id, pollEvents, rootRunId, running, staleDirect, viewEpoch]);

  const activeNodes = useMemo<RunEventsNode[]>(() => {
    if (!directTurnId) return nodes;
    if (!directSnapshot || staleDirect) return [];
    const rawNodes = directSnapshot?.nodes ?? [];
    const runMap = new Map((directSnapshot?.runs ?? []).map((r) => [r.runId, r]));
    if (rawNodes.length > 0) {
      return rawNodes.map((n) => {
        const run = runMap.get(n.runId);
        return {
          ...n,
          handoff: n.handoff ?? run?.handoff ?? null,
          error: n.error ?? (n.status === 'failed' ? (run?.terminalReceipt?.summary ?? undefined) : undefined),
        };
      });
    }
    return (directSnapshot?.runs ?? []).map((r) => ({
      runId: r.runId,
      parentRunId: r.parentRunId ?? null,
      slotId: r.slotId ?? null,
      slotEpoch: r.slotEpoch ?? null,
      botId: r.botId,
      status: r.status,
      handoff: r.handoff ?? null,
      error: r.status === 'failed' ? (r.terminalReceipt?.summary ?? undefined) : undefined,
    }));
  }, [directSnapshot, directTurnId, nodes, staleDirect]);

  const effectiveRootRunId = rootRunId || directSnapshot?.runs[0]?.rootRunId || activeNodes[0]?.runId;

  const tree = useMemo(
    () => (effectiveRootRunId && activeNodes.length ? buildFlowTree(effectiveRootRunId, activeNodes, botNames) : null),
    [activeNodes, botNames, effectiveRootRunId]
  );

  const layout = useMemo(
    () =>
      tree
        ? layoutRunTree(tree, {
            containerWidth: stageSize.width,
            containerHeight: stageSize.height,
          })
        : null,
    [stageSize.height, stageSize.width, tree]
  );

  const hasStage = Boolean(layout?.nodes.length);
  useLayoutEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const update = () => {
      const { width, height } = el.getBoundingClientRect();
      if (width > 0 && height > 0) {
        setStageSize((prev) => (prev.width === width && prev.height === height ? prev : { width, height }));
      }
    };
    update();
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, [hasStage]);

  const fitScale = layout?.scale;
  const scale = transform.scale ?? fitScale ?? 1;
  useEffect(() => {
    const el = stageRef.current;
    if (!el || !fitScale) return;
    const onWheel = (e: WheelEvent) => {
      if ((e.target as Element).closest('[data-popover="true"]')) return;
      e.preventDefault();
      e.stopPropagation();
      const rect = el.getBoundingClientRect();
      const factor = e.deltaY < 0 ? 1.12 : 1 / 1.12;
      setTransform((cur) => {
        const currentScale = cur.scale ?? fitScale;
        return computePointerAnchoredZoom({
          ...cur,
          scale: currentScale,
          fitScale,
          nextScale: currentScale * factor,
          pointerX: e.clientX - rect.left - rect.width / 2,
          pointerY: e.clientY - rect.top - rect.height / 2,
        });
      });
    };
    el.addEventListener('wheel', onWheel, { passive: false });
    return () => el.removeEventListener('wheel', onWheel);
  }, [fitScale]);

  const instanceLabels = useMemo(
    () => (tree ? computeBotInstanceLabels(tree.runs) : new Map<string, number>()),
    [tree]
  );

  const positionedRects = useMemo(() => {
    const map = new Map<string, FlowRect>();
    if (!layout) return map;
    map.set(
      COORDINATOR_ID,
      rectFromCenter(layout.coordinator.x, layout.coordinator.y, layout.coordinator.radius * 2, ANCHOR_HEIGHT)
    );
    map.set(SINK_ID, rectFromCenter(layout.sink.x, layout.sink.y, layout.sink.radius * 2, ANCHOR_HEIGHT));
    for (const node of layout.nodes) {
      const off = dragOffsets[node.run.runId];
      const cx = node.x + (off?.dx ?? 0);
      const cy = node.y + (off?.dy ?? 0);
      map.set(node.run.runId, rectFromCenter(cx, cy, node.width, node.height));
    }
    return map;
  }, [dragOffsets, layout]);

  const routedEdges = useMemo(() => {
    if (!layout) return [];
    const obstacles = Array.from(positionedRects.values());
    const stacked =
      layout.compact &&
      layout.nodes.length > 1 &&
      layout.nodes.every((node) => node.column === 1) &&
      !Object.keys(dragOffsets).length;
    return layout.edges.map((edge, idx) => {
      const fromRect = positionedRects.get(edge.fromId);
      const toRect = positionedRects.get(edge.toId);
      if (!fromRect || !toRect) return { edge, routed: { points: [], d: '' } };
      return {
        edge,
        routed: routeObstacleAvoidingEdge(fromRect, toRect, obstacles, edge.kind, {
          margin: 12,
          laneIndex: idx % 4,
          stacked,
        }),
      };
    });
  }, [dragOffsets, layout, positionedRects]);

  const selectedNode = useMemo(
    () => layout?.nodes.find((n) => n.run.runId === selectedRunId) ?? null,
    [layout, selectedRunId]
  );

  const popoverPos = useMemo(() => {
    if (!selectedNode || !layout) return null;
    const rect = positionedRects.get(selectedNode.run.runId);
    if (!rect) return null;
    const tx = (stageSize.width - layout.width * scale) / 2 + transform.tx;
    const ty = (stageSize.height - layout.height * scale) / 2 + transform.ty;
    const screenRect: FlowRect = {
      left: rect.left * scale + tx,
      top: rect.top * scale + ty,
      right: rect.right * scale + tx,
      bottom: rect.bottom * scale + ty,
    };
    const popoverHeight = Math.min(220, stageSize.height - 20);
    const pos = computeAnchoredPopoverPosition({
      stageWidth: stageSize.width,
      stageHeight: stageSize.height,
      nodeRect: screenRect,
      popoverWidth: Math.min(320, stageSize.width - 20),
      popoverHeight,
    });
    const bottom =
      pos.side === 'clamped' && pos.top + popoverHeight <= screenRect.top ? Math.min(screenRect.top - 12, stageSize.height - 10) : stageSize.height - 10;
    return { left: pos.left, top: pos.top, maxHeight: bottom - pos.top };
  }, [layout, positionedRects, scale, selectedNode, stageSize, transform]);

  const closePopover = useCallback(() => {
    visibleReplaceId.current = null;
    setSelectedRunId(null);
    setReplaceOpen(false);
    setReplaceFeedback(null);
    setTimeout(() => triggerRef.current?.focus(), 0);
  }, []);

  useEffect(() => {
    if (!selectedRunId) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        closePopover();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [closePopover, selectedRunId]);

  const openNodePopover = (runId: string, el: HTMLButtonElement | null) => {
    visibleReplaceId.current = null;
    triggerRef.current = el;
    setSelectedRunId(runId);
    setToolsExpanded(false);
    setShowFullOutput(false);
    setReplaceOpen(false);
    setReplaceFeedback(null);
    const node = activeNodes.find((n) => n.runId === runId);
    setReplaceBotId(node?.botId || groupMembers[0]?.id || '');
    setRevisedTask('');
  };

  const replaceableRun =
    selectedNode &&
    selectedNode.run.current !== false &&
    (selectedNode.run.status === 'failed' || selectedNode.run.status === 'timeout')
      ? selectedNode.run
      : null;
  const canReplace = Boolean(group?.id && turnId && replaceableRun);

  const submitReplaceRun = async () => {
    if (!replaceableRun || !group?.id || !turnId || replacingRunId) return;
    const run = replaceableRun;
    const cursors = afterSeqRef.current;
    const requestId = crypto.randomUUID();
    visibleReplaceId.current = requestId;
    setReplacingRunId(run.runId);
    setReplaceFeedback(null);
    const body: Record<string, unknown> = {
      groupId: group.id,
      turnId,
      runId: run.runId,
      ...(typeof run.slotEpoch === 'number' ? { expectedSlotEpoch: run.slotEpoch } : {}),
      ...(replaceBotId ? { newBotId: replaceBotId } : { botId: run.botId }),
      ...(revisedTask.trim() ? { revisedTask: revisedTask.trim() } : {}),
    };
    const res = await callReview<ReplaceRunData>('replaceRun', body, requestId);
    if (afterSeqRef.current !== cursors) return;
    setReplacingRunId(null);
    if (res.ok) {
      onReplaced?.();
      void pollEvents();
    }
    if (visibleReplaceId.current !== requestId) return;
    visibleReplaceId.current = null;
    if (res.ok === false) {
      setReplaceFeedback({ kind: 'err', text: `${res.code}: ${res.error}` });
      return;
    }
    setReplaceFeedback({
      kind: 'ok',
      text: `epoch ${res.data.slotEpoch}${res.data.runId ? ` · ${res.data.runId.slice(0, 8)}` : ''}`,
    });
    setReplaceOpen(false);
  };

  const resetView = () => {
    setTransform({ tx: 0, ty: 0 });
    setDragOffsets({});
  };

  if (!effectiveRootRunId || !layout || layout.nodes.length === 0) {
    return (
      <div className={css.body} data-testid='topology-empty'>
        <div className={css.empty}>
          <div>{t.topologyEmpty}</div>
          <div className={css.toolbar} style={{ justifyContent: 'center' }}>
            {groupMembers.map((b) => (
              <span key={b.id} className={css.pill}>
                <BotAvatar bot={b} size={16} />
                {b.name}
              </span>
            ))}
          </div>
        </div>
      </div>
    );
  }

  const renderMetrics = (runs: RunEventsNode[], mode: 'total' | 'node' | 'detail') => {
    const telemetry = aggregateTreeTelemetry(runs);
    const units = { step: t.topologySteps, turn: labels.turn, call: labels.call };
    const steps = Array.from(
      telemetry.stepsByUnit,
      ([unit, value]) => `${value} ${units[unit]}`
    ).join(' · ');
    const metric = (key: string, label: string, value: string | undefined, partial: boolean) => (
      <span
        className={css.topoMetric}
        data-testid={mode === 'total' ? `topology-total-${key}` : undefined}
        title={`${label} ${value ?? labels.missing}${partial ? ` · ${labels.partial}` : ''}`}
      >
        <span>
          {label}
          {partial && <small> · {labels.partial}</small>}
        </span>
        <strong data-missing={value === undefined}>{value ?? labels.missing}</strong>
      </span>
    );
    return (
      <div className={css.topoMetricRow}>
        {metric(
          'tokens',
          t.topologyTokens,
          telemetry.hasUsage ? formatTokenCount(telemetry.totalTokens) : undefined,
          telemetry.partialTokens
        )}
        {metric('steps', labels.steps, steps || undefined, telemetry.partialSteps)}
        {metric(
          'tools',
          t.topologyTools,
          telemetry.hasTools ? String(telemetry.totalToolCalls) : undefined,
          telemetry.partialTools
        )}
      </div>
    );
  };

  const selectedTools = normalizeDisplayTools(selectedNode?.run.telemetry?.tools ?? []);
  const selectedEvents = selectedNode ? (eventsByRun[selectedNode.run.runId] ?? []) : [];

  return (
    <div className={css.topoWrap} data-testid='topology-tab'>
      <div className={css.topoBar}>
        {renderMetrics(activeNodes, 'total')}
        <span className={css.topoActions}>
          <span className={css.mono}>{Math.round(scale * 100)}%</span>
          <Button size='mini' onClick={resetView}>
            {t.topologyReset}
          </Button>
          <Button size='mini' icon={<Refresh size={12} />} aria-label={t.reload} onClick={() => void pollEvents()} />
        </span>
      </div>

      {disconnected && (
        <div
          className={`${css.banner} ${css.bannerWarn}`}
          style={{ margin: '6px 8px 0' }}
          data-testid='topology-reconnect'
        >
          {t.topologyReconnect}
        </div>
      )}

      <div
        ref={stageRef}
        className={css.topoStage}
        data-testid='topology-stage'
        onDoubleClick={(e) => {
          if (!(e.target as Element).closest('button, [data-popover="true"]')) resetView();
        }}
        onPointerDown={(e) => {
          if (e.button !== 0) return;
          if ((e.target as HTMLElement).closest('button, [data-popover="true"]')) return;
          dragState.current = {
            mode: 'pan',
            startX: e.clientX,
            startY: e.clientY,
            origTx: transform.tx,
            origTy: transform.ty,
          };
        }}
        onPointerMove={(e) => {
          const d = dragState.current;
          if (!d) return;
          if (e.buttons === 0) {
            clearDrag();
            return;
          }
          if (d.mode === 'pan') {
            setTransform((cur) => ({
              ...cur,
              tx: d.origTx + (e.clientX - d.startX),
              ty: d.origTy + (e.clientY - d.startY),
            }));
          } else {
            const dx = (e.clientX - d.startX) / scale;
            const dy = (e.clientY - d.startY) / scale;
            if (!d.moved && Math.hypot(dx, dy) * scale <= 4) return;
            d.moved = true;
            setDragOffsets((prev) => ({
              ...prev,
              [d.runId]: { dx: d.origDx + dx, dy: d.origDy + dy },
            }));
          }
        }}
        onPointerUp={clearDrag}
        onPointerCancel={clearDrag}
      >
        <div
          className={css.topoViewport}
          style={{
            width: layout.width,
            height: layout.height,
            transform: `translate(${transform.tx}px, ${transform.ty}px) scale(${scale}) translate(-50%, -50%)`,
          }}
        >
          <svg className={css.topoSvg} width={layout.width} height={layout.height} aria-hidden='true'>
            {routedEdges.map(({ edge, routed }, idx) => {
              const style = EDGE_STYLE[edge.kind];
              const stroke =
                edge.kind === 'return' && edge.outcome === 'failed' ? 'var(--danger, #f53f3f)' : style.stroke;
              return (
                <path
                  key={`${edge.fromId}-${edge.toId}-${edge.kind}-${idx}`}
                  d={routed.d}
                  fill='none'
                  stroke={stroke}
                  strokeWidth={style.width}
                  strokeDasharray={style.dash}
                  className={edge.active && edge.kind === 'dispatch' ? css.topoEdgeActive : undefined}
                  data-edge-kind={edge.kind}
                />
              );
            })}
          </svg>

          <div
            className={css.topoAnchor}
            style={{
              left: layout.coordinator.x,
              top: layout.coordinator.y,
              width: layout.coordinator.radius * 2,
              height: ANCHOR_HEIGHT,
            }}
          >
            {t.origin}
          </div>

          <div
            className={css.topoAnchor}
            data-status={layout.sink.status}
            style={{
              left: layout.sink.x,
              top: layout.sink.y,
              width: layout.sink.radius * 2,
              height: ANCHOR_HEIGHT,
            }}
          >
            {statusLabel(layout.sink.status)}
          </div>

          {layout.nodes.map((node) => {
            const run = node.run;
            const bot = botMap.get(run.botId);
            const num = instanceLabels.get(run.runId);
            const off = dragOffsets[run.runId];
            const cx = node.x + (off?.dx ?? 0);
            const cy = node.y + (off?.dy ?? 0);
            return (
              <button
                key={run.runId}
                type='button'
                className={css.topoCard}
                data-testid='topology-node'
                data-run-id={run.runId}
                data-status={run.status}
                data-selected={selectedRunId === run.runId}
                data-highlighted={highlightedRunId === run.runId}
                style={{ left: cx, top: cy, width: node.width, height: node.height }}
                onPointerDown={(e) => {
                  if (e.button !== 0) return;
                  e.stopPropagation();
                  dragState.current = {
                    mode: 'node',
                    runId: run.runId,
                    startX: e.clientX,
                    startY: e.clientY,
                    origDx: off?.dx ?? 0,
                    origDy: off?.dy ?? 0,
                    moved: false,
                  };
                }}
                onClick={(e) => {
                  if (suppressClickRunId.current === run.runId) {
                    suppressClickRunId.current = null;
                    return;
                  }
                  if (dragState.current?.mode === 'node' && dragState.current.moved) return;
                  openNodePopover(run.runId, e.currentTarget);
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault();
                    openNodePopover(run.runId, e.currentTarget);
                  }
                }}
              >
                <div className={css.topoCardHead}>
                  <BotAvatar bot={bot ?? { id: run.botId, name: run.botName }} size={20} />
                  <strong className={css.ellipsis} title={run.botName}>
                    {run.botName}
                  </strong>
                  {num && <small>#{num}</small>}
                  {run.slotEpoch ? <small>e{run.slotEpoch}</small> : null}
                  <span className={`${css.pill} ${css.topoStatus}`} data-status={run.status}>
                    {statusLabel(run.status)}
                  </span>
                </div>
                {renderMetrics([run], 'node')}
              </button>
            );
          })}
        </div>

        {selectedNode && popoverPos && (
          <div
            role='region'
            aria-label={`${selectedNode.run.botName} · ${t.reviewTopology}`}
            data-popover='true'
            data-testid='topology-node-popover'
            className={css.popover}
            style={popoverPos}
          >
            <div className={css.toolbar}>
              <strong>{selectedNode.run.botName}</strong>
              <span className={`${css.pill} ${css.topoStatus}`} data-status={selectedNode.run.status}>
                {statusLabel(selectedNode.run.status)}
              </span>
              <span className={css.spacer} />
              <Button size='mini' type='text' aria-label={t.close} icon={<Close size={13} />} onClick={closePopover} />
            </div>

            {renderMetrics([selectedNode.run], 'detail')}
            {selectedNode.run.telemetry?.reportedModel && <small>{selectedNode.run.telemetry.reportedModel}</small>}

            {selectedTools.length > 0 && (
              <div>
                <Button
                  size='mini'
                  type='text'
                  aria-expanded={toolsExpanded}
                  onClick={() => setToolsExpanded((v) => !v)}
                >
                  {t.topologyTools} {toolsExpanded ? '▴' : '▾'}
                </Button>
                {toolsExpanded && (
                  <div className={css.pathList}>
                    {selectedTools.map((tool) => (
                      <div key={tool.name} className={css.toolbar}>
                        <span className={css.mono}>{tool.name}</span>
                        <span className={css.spacer} />
                        <span>×{tool.count}</span>
                        {tool.running > 0 && (
                          <span>
                            {t.running} {tool.running}
                          </span>
                        )}
                        {tool.errors > 0 && (
                          <span className={css.metricRed}>
                            {labels.failed} {tool.errors}
                          </span>
                        )}
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}

            {(selectedNode.run.handoff?.summary || selectedNode.run.error) && (
              <div>
                <small>{t.topologySummary}</small>
                <div className={css.banner}>{selectedNode.run.handoff?.summary || selectedNode.run.error}</div>
              </div>
            )}

            {(selectedNode.run.output || selectedEvents.length > 0) && (
              <div>
                <Button size='mini' type='text' onClick={() => setShowFullOutput((v) => !v)}>
                  {t.topologyOutput}
                </Button>
                {showFullOutput && (
                  <pre className={css.codeBlock} style={{ maxHeight: 120 }}>
                    {selectedNode.run.output ||
                      selectedEvents.map((ev) => `[#${ev.seq} ${ev.kind}] ${JSON.stringify(ev.payload)}`).join('\n')}
                  </pre>
                )}
              </div>
            )}

            <div className={css.toolbar}>
              <Button size='mini' onClick={() => onLocateMessage(selectedNode.run.runId)}>
                {t.locateMessage}
              </Button>
              <Button size='mini' onClick={() => onInspectChanges(selectedNode.run.runId)}>
                {t.viewChanges}
              </Button>
              {canReplace && (
                <Button size='mini' type='primary' onClick={() => setReplaceOpen((v) => !v)}>
                  {t.topologyReplace}
                </Button>
              )}
            </div>

            {replaceFeedback && (
              <div className={`${css.banner} ${replaceFeedback.kind === 'err' ? css.bannerError : css.bannerOk}`}>
                {replaceFeedback.text}
              </div>
            )}

            {replaceOpen && canReplace && (
              <div className={css.manualScopeBox} data-testid='replace-run-form'>
                <small>{t.topologyReplaceBot}</small>
                <Select
                  size='small'
                  aria-label={t.topologyReplaceBot}
                  value={replaceBotId}
                  onChange={setReplaceBotId}
                  options={groupMembers.map((b) => ({ label: `${b.name} (${b.id})`, value: b.id }))}
                />
                <Input.TextArea
                  autoSize={{ minRows: 2, maxRows: 4 }}
                  aria-label={t.topologyRevisedTask}
                  placeholder={t.topologyRevisedTask}
                  value={revisedTask}
                  onChange={setRevisedTask}
                />
                <Button
                  size='small'
                  type='primary'
                  loading={replacingRunId === selectedNode.run.runId}
                  disabled={replacingRunId !== null}
                  onClick={() => void submitReplaceRun()}
                >
                  {t.topologyReplaceSubmit}
                </Button>
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
