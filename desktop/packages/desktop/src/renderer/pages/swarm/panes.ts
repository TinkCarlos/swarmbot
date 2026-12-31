export type Pane = { key: string; tabs: string[]; current: string; projectId?: string };
export type Layout = { panes: Pane[]; focus: string };
export const emptyPane = (key: string): Pane => ({ key, tabs: [''], current: '' });
export const initial: Layout = { panes: [emptyPane('first')], focus: 'first' };
export const layoutKey = 'swarm.workbench.v1';

// Only tab identities are persisted. A closed tab never deletes or cancels its session.
export function restoreLayout(ids: Set<string>, stored: string | null): Layout {
  if (!stored) return initial;
  try {
    const raw: Layout = JSON.parse(stored);
    const seen = new Set<string>();
    const keys = new Set<string>();
    const panes: Pane[] = [];
    for (const p of raw.panes) {
      if (!p?.key || typeof p.key !== 'string' || keys.has(p.key)) continue;
      keys.add(p.key);
      const tabs = Array.from(new Set(p.tabs.filter((id) => !id || (ids.has(id) && !seen.has(id)))));
      if (!tabs.length) continue;
      for (const id of tabs) seen.add(id);
      panes.push({ key: p.key, tabs, projectId: p.projectId, current: tabs.includes(p.current) ? p.current : tabs[0] });
    }
    return panes.length ? { panes, focus: panes.some((p) => p.key === raw.focus) ? raw.focus : panes[0].key } : initial;
  } catch {
    return initial;
  }
}
export function openTab(layout: Layout, key: string, id: string): Layout {
  if (!layout.panes.some((p) => p.key === key)) return layout;
  const existing = id && layout.panes.find((p) => p.tabs.includes(id));
  const focus = existing ? existing.key : key;
  const panes = layout.panes.map((p) => {
    if (p.key !== focus) return p;
    const tabs = p.tabs.includes(id) ? p.tabs : [...p.tabs.filter(Boolean), id];
    return { ...p, tabs, current: id };
  });
  return { panes, focus };
}
export function closeTab(layout: Layout, key: string, id?: string): Layout {
  const panes: Pane[] = [];
  let next = 0;
  for (const p of layout.panes) {
    if (p.key !== key) {
      panes.push(p);
      continue;
    }
    next = panes.length;
    if (id === undefined) continue;
    const tabs = p.tabs.filter((t) => t !== id);
    if (tabs.length)
      panes.push({ ...p, tabs, current: p.current === id ? tabs[Math.max(0, p.tabs.indexOf(id) - 1)] : p.current });
  }
  if (!panes.length) {
    const fresh = crypto.randomUUID();
    return { panes: [emptyPane(fresh)], focus: fresh };
  }
  return {
    panes,
    focus: panes.some((p) => p.key === layout.focus) ? layout.focus : panes[Math.min(next, panes.length - 1)].key,
  };
}
export function split(layout: Layout, key: string, next: string): Layout {
  const panes = layout.panes.slice();
  panes.splice(panes.findIndex((p) => p.key === key) + 1, 0, emptyPane(next));
  return { panes, focus: next };
}

// A moved tab has only one owner. Keep its source pane usable even if it was the last tab.
export function moveTab(layout: Layout, key: string, id: string, before?: string): Layout {
  if (!id || before === id || !layout.panes.some((p) => p.key === key)) return layout;
  const panes = layout.panes.map((p) => {
    const tabs = p.tabs.filter((t) => t !== id);
    if (p.key !== key) {
      if (!tabs.length) return { ...p, tabs: [''], current: '' };
      return { ...p, tabs, current: p.current === id ? tabs[0] : p.current };
    }
    const order = tabs.filter(Boolean);
    const pos = before ? order.indexOf(before) : -1;
    order.splice(pos < 0 ? order.length : pos, 0, id);
    return { ...p, tabs: order, current: id };
  });
  return { panes, focus: key };
}
