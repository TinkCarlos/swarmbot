import { describe, expect, it } from 'vitest';
import {
  ANCHOR_HEIGHT,
  COORDINATOR_ID,
  MAX_ZOOM,
  MIN_ZOOM,
  SINK_ID,
  aggregateTreeTelemetry,
  buildFlowTree,
  clampPopoverPosition,
  computeAnchoredPopoverPosition,
  computeBotInstanceLabels,
  computePointerAnchoredZoom,
  formatTokenCount,
  layoutRunTree,
  normalizeDisplayTools,
  polylineIntersectsAnyRect,
  rectFromCenter,
  routeObstacleAvoidingEdge,
  type FlowRect,
} from '../../../packages/desktop/src/renderer/pages/swarm/review/flowLayout';

describe('SwarmBot topology layout, obstacle-avoiding routing, zoom & telemetry', () => {
  it('routes skip-column layouts with zero card crossings', () => {
    const tree = buildFlowTree('r1', [
      {
        runId: 'r1',
        parentRunId: null,
        botId: 'lead',
        botName: 'Lead',
        status: 'completed',
        callDepth: 0,
        startedAt: '2026-01-01T00:00:00.000Z',
      },
      {
        runId: 'r2',
        parentRunId: 'r1',
        botId: 'coder',
        botName: 'Coder',
        status: 'completed',
        callDepth: 1,
        startedAt: '2026-01-01T00:00:01.000Z',
      },
      {
        runId: 'r3',
        parentRunId: 'r1',
        botId: 'tester',
        botName: 'Tester',
        status: 'completed',
        callDepth: 1,
        startedAt: '2026-01-01T00:00:02.000Z',
      },
      {
        runId: 'r4',
        parentRunId: 'r2',
        botId: 'reviewer',
        botName: 'Reviewer',
        status: 'completed',
        callDepth: 2,
        fromRunIds: ['r1', 'r3'],
        peerReadRunIds: ['r1'],
        startedAt: '2026-01-01T00:00:03.000Z',
      },
    ]);

    const layout = layoutRunTree(tree, { containerWidth: 960, containerHeight: 480 });
    expect(layout.width * layout.scale).toBeLessThanOrEqual(960);
    expect(layout.height * layout.scale).toBeLessThanOrEqual(480);
    const fit = layoutRunTree(tree, { containerWidth: 300, containerHeight: 360 });
    expect(fit.scale).toBeLessThan(MIN_ZOOM);
    expect(fit.width * fit.scale).toBeLessThanOrEqual(300);
    expect(fit.height * fit.scale).toBeLessThanOrEqual(360);
    const zoom = computePointerAnchoredZoom({
      scale: fit.scale,
      fitScale: fit.scale,
      nextScale: fit.scale * 1.12,
      tx: 0,
      ty: 0,
      pointerX: 0,
      pointerY: 0,
    });
    expect(zoom.scale).toBeCloseTo(fit.scale * 1.12);
    expect(aggregateTreeTelemetry(tree.runs)).toMatchObject({
      hasUsage: false,
      hasSteps: false,
      hasTools: false,
    });
    const rects = new Map<string, FlowRect>();
    rects.set(
      COORDINATOR_ID,
      rectFromCenter(layout.coordinator.x, layout.coordinator.y, layout.coordinator.radius * 2, ANCHOR_HEIGHT)
    );
    rects.set(SINK_ID, rectFromCenter(layout.sink.x, layout.sink.y, layout.sink.radius * 2, ANCHOR_HEIGHT));
    for (const n of layout.nodes) {
      rects.set(n.run.runId, rectFromCenter(n.x, n.y, n.width, n.height));
    }

    const allRects = Array.from(rects.values());
    expect(layout.edges.some((e) => e.kind === 'context')).toBe(true);
    expect(layout.edges.some((e) => e.kind === 'read')).toBe(true);
    expect(layout.edges.some((e) => e.kind === 'return')).toBe(true);
    expect(layout.edges.some((e) => e.kind === 'sink')).toBe(true);

    for (let i = 0; i < layout.edges.length; i += 1) {
      const edge = layout.edges[i];
      const fromRect = rects.get(edge.fromId)!;
      const toRect = rects.get(edge.toId)!;
      const routed = routeObstacleAvoidingEdge(fromRect, toRect, allRects, edge.kind, {
        margin: 12,
        laneIndex: i % 4,
      });
      expect(routed.points.length).toBeGreaterThanOrEqual(2);
      expect(routed.d.startsWith('M ')).toBe(true);
      // Every segment must be strictly orthogonal.
      for (let k = 0; k < routed.points.length - 1; k += 1) {
        const a = routed.points[k];
        const b = routed.points[k + 1];
        const horizontal = Math.abs(a.y - b.y) < 0.2;
        const vertical = Math.abs(a.x - b.x) < 0.2;
        expect(horizontal || vertical).toBe(true);
      }
      // 0 card crossings against ALL card rectangles (including source, target, and intermediate cards).
      expect(polylineIntersectsAnyRect(routed.points, allRects, 0.05)).toBe(false);
    }
  });

  it('maintains zero card crossings after nodes are dragged across direct paths and behind parents', () => {
    const fromRect = rectFromCenter(120, 200, 160, 74);
    // Dragged blocker directly centered between fromRect and toRect
    const blockerA = rectFromCenter(340, 200, 160, 74);
    const blockerB = rectFromCenter(340, 100, 160, 74);
    const toRect = rectFromCenter(560, 200, 160, 74);
    const obstacles = [fromRect, blockerA, blockerB, toRect];

    const forward = routeObstacleAvoidingEdge(fromRect, toRect, obstacles, 'dispatch', { margin: 12 });
    expect(polylineIntersectsAnyRect(forward.points, obstacles, 0.05)).toBe(false);

    // Drag target behind & above source with blocker in between
    const draggedTarget = rectFromCenter(120, 40, 160, 74);
    const midBlocker = rectFromCenter(120, 120, 160, 64);
    const draggedSet = [fromRect, midBlocker, draggedTarget];
    const reversed = routeObstacleAvoidingEdge(fromRect, draggedTarget, draggedSet, 'return', { margin: 10 });
    expect(polylineIntersectsAnyRect(reversed.points, draggedSet, 0.05)).toBe(false);
  });

  it('keeps pointer world point invariant under zoom and clamps scale within [0.35, 2.5]', () => {
    const start = { scale: 1, tx: 40, ty: 20 };
    const pointerX = 280;
    const pointerY = 160;
    const worldBeforeX = (pointerX - start.tx) / start.scale;
    const worldBeforeY = (pointerY - start.ty) / start.scale;

    const zoomedIn = computePointerAnchoredZoom({
      ...start,
      nextScale: 1.8,
      pointerX,
      pointerY,
    });
    expect(zoomedIn.scale).toBeCloseTo(1.8, 5);
    expect((pointerX - zoomedIn.tx) / zoomedIn.scale).toBeCloseTo(worldBeforeX, 5);
    expect((pointerY - zoomedIn.ty) / zoomedIn.scale).toBeCloseTo(worldBeforeY, 5);

    const tooSmall = computePointerAnchoredZoom({ ...zoomedIn, nextScale: 0.05, pointerX, pointerY });
    expect(tooSmall.scale).toBe(MIN_ZOOM);
    expect((pointerX - tooSmall.tx) / tooSmall.scale).toBeCloseTo(worldBeforeX, 5);

    const tooLarge = computePointerAnchoredZoom({ ...zoomedIn, nextScale: 9.0, pointerX, pointerY });
    expect(tooLarge.scale).toBe(MAX_ZOOM);
    expect((pointerX - tooLarge.tx) / tooLarge.scale).toBeCloseTo(worldBeforeX, 5);
  });

  it('clamps anchored popover coordinates within stage bounds without clipping', () => {
    const rightPos = computeAnchoredPopoverPosition({
      stageWidth: 800,
      stageHeight: 500,
      nodeRect: { left: 60, top: 120, right: 220, bottom: 190 },
      popoverWidth: 320,
      popoverHeight: 280,
    });
    expect(rightPos.side).toBe('right');
    expect(rightPos.left).toBe(232);
    expect(rightPos.left + 320).toBeLessThanOrEqual(790);

    const flippedLeft = computeAnchoredPopoverPosition({
      stageWidth: 640,
      stageHeight: 400,
      nodeRect: { left: 450, top: 300, right: 610, bottom: 370 },
      popoverWidth: 300,
      popoverHeight: 260,
    });
    expect(flippedLeft.side).toBe('left');
    expect(flippedLeft.left).toBeGreaterThanOrEqual(10);
    expect(flippedLeft.top + 260).toBeLessThanOrEqual(390);

    const narrowClamped = clampPopoverPosition(
      { left: -40, top: 900 },
      { stageWidth: 340, maxBottom: 300, popoverWidth: 320, popoverHeight: 240, pad: 10 }
    );
    expect(narrowClamped.left).toBe(10);
    expect(narrowClamped.top).toBe(50);
  });

  it('preserves step units, deduplicates tools and assigns stable bot instance numbers', () => {
    const runs = [
      {
        runId: 'run-a',
        botId: 'codex',
        botName: 'Codex',
        slotId: 'slot-1',
        status: 'completed',
        startedAt: '2026-01-01T00:00:00.000Z',
        telemetry: {
          usage: { inputTokens: 1200, outputTokens: 800, totalTokens: 2000 },
          steps: { value: 4, unit: 'step' as const },
          totalToolCalls: 5,
          throughSeq: 12,
          tools: [
            { name: 'command_execution', count: 3, running: 0, errors: 0 },
            { name: 'bash', count: 3, running: 0, errors: 1 },
            { name: 'mcp__srv__read_file', count: 2, running: 0, errors: 0 },
          ],
        },
      },
      {
        runId: 'run-b',
        botId: 'codex',
        botName: 'Codex',
        slotId: 'slot-2',
        status: 'completed',
        startedAt: '2026-01-01T00:00:05.000Z',
        telemetry: {
          usage: { inputTokens: 400, outputTokens: 250, totalTokens: 650 },
          steps: { value: 2, unit: 'turn' as const },
          totalToolCalls: 2,
          throughSeq: 19,
        },
      },
    ];

    const summary = aggregateTreeTelemetry(runs);
    expect(aggregateTreeTelemetry([{ telemetry: { usage: { totalTokens: 1446, partial: true } } }]))
      .toMatchObject({ totalTokens: 1446, hasUsage: true, partialTokens: true });
    expect(summary).toEqual({
      totalTokens: 2650,
      hasUsage: true,
      totalToolCalls: 7,
      totalSteps: 6,
      hasSteps: true,
      throughSeq: 19,
      stepsByUnit: new Map([
        ['step', 4],
        ['turn', 2],
      ]),
      hasTools: true,
      partialTokens: false,
      partialSteps: false,
      partialTools: false,
    });
    expect(formatTokenCount(2650)).toBe('2.6k');
    expect(formatTokenCount(1_250_000)).toBe('1.25M');

    const tools = normalizeDisplayTools(runs[0].telemetry.tools ?? []);
    expect(tools).toEqual([
      { name: 'bash', count: 3, running: 0, errors: 1 },
      { name: 'read_file', count: 2, running: 0, errors: 0 },
    ]);

    const labels = computeBotInstanceLabels(runs);
    expect(labels.get('run-a')).toBe(1);
    expect(labels.get('run-b')).toBe(2);

    const narrow = layoutRunTree(buildFlowTree('run-a', runs), { containerWidth: 320, containerHeight: 600 });
    expect(narrow.scale).toBe(1);
    expect(narrow.nodes[0].x).toBe(narrow.width / 2);
    expect(narrow.nodes[1].y - narrow.nodes[0].y).toBeGreaterThan(narrow.nodeHeight);
  });
});
