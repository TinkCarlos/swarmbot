import { describe, expect, it } from 'vitest';
import { closeTab, initial, moveTab, openTab, restoreLayout, split } from '../../../packages/desktop/src/renderer/pages/swarm/panes';

describe('SwarmBot pane ownership', () => {
  it('keeps three independent panes and does not steal focus on a late create', () => {
    const layout = split(split(initial, initial.focus, 'middle'), 'middle', 'right');
    expect(layout.panes).toHaveLength(3);
    const closed = closeTab(layout, 'middle');
    expect(openTab(closed, 'middle', 'late')).toBe(closed);
    expect(closed.focus).toBe('right');
    expect(restoreLayout(new Set(), JSON.stringify(layout))).toEqual(layout);
  });

  it('focuses an existing tab instead of sharing its context between columns', () => {
    const first = openTab(initial, initial.focus, 'pi');
    const layout = openTab(split(first, first.focus, 'next'), 'next', 'cursor');
    const selection = openTab(layout, 'next', 'pi');
    expect(selection.focus).toBe(first.focus);
    expect(selection.panes.map((p) => p.current)).toEqual(['pi', 'cursor']);
    const tabs = openTab(layout, 'next', 'codex');
    expect(closeTab(tabs, 'next', 'codex').panes[1].current).toBe('cursor');
    expect(restoreLayout(new Set(['pi', 'cursor']), JSON.stringify(tabs))).toEqual(layout);
    const moved = moveTab(tabs, 'next', 'pi', 'cursor');
    expect(moved.panes.map(p => p.tabs)).toEqual([[''], ['pi', 'cursor', 'codex']]);
    const reordered = moveTab(moved, 'next', 'codex', 'pi');
    expect(reordered.panes[1].tabs).toEqual(['codex', 'pi', 'cursor']);
    expect(reordered.panes[1].current).toBe('codex');
  });
});
