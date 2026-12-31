import { active, TOOLS, type State, type Session, type Group, type Project } from '../types';

export type View = 'all' | 'pinned' | 'favorite' | 'groups' | 'running' | 'recent' | 'unread' | 'archived';
type Section = { project?: Project; sessions: Session[]; groups: Group[] };

const LEADING_SESSION_ID_PREFIX =
  /^(?:(?:codex|claude|pi|cursor|opencode|antigravity|acp|sdk|ide)\s*:\s*(?:[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}|[0-9a-f]{8,32}|ses_[a-zA-Z0-9_-]+)|[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}|ses_[a-zA-Z0-9_-]+)(?:[\s,;:：|·—-]+|$)/i;
const SESSION_ID_PLACEHOLDER =
  /^(?:(?:antigravity|codex|claude(?:\s+code)?|cursor|opencode|pi)\s+[0-9a-f]{6,32}|[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}|ses_[a-zA-Z0-9_-]+|(?:sdk|ide):[0-9a-f-]+)$/i;

export function sanitizeSessionTitle(raw?: string): string {
  let s = (raw ?? '').trim().replace(/\s+/g, ' ');
  while (LEADING_SESSION_ID_PREFIX.test(s)) {
    s = s.replace(LEADING_SESSION_ID_PREFIX, '').trim();
  }
  return !s || SESSION_ID_PLACEHOLDER.test(s) ? '' : s;
}

export const firstPrompt = (s: Session) => {
  const text = s.messages.find((m) => m.role === 'user' && m.text.trim())?.text;
  const cleaned = sanitizeSessionTitle(text);
  return cleaned ? cleaned.slice(0, 48) : undefined;
};
export const titleOf = (s: Session) => {
  if (s.renamed && s.title.trim()) return s.title.trim();
  if (s.native) return sanitizeSessionTitle(s.title) || firstPrompt(s) || toolName(s.native.agent || s.targetId);
  return firstPrompt(s) || sanitizeSessionTitle(s.title) || (s.kind === 'solo' ? toolName(s.targetId) : s.title);
};
export const timestamp = (s: Session) => s.updatedAt || s.messages.at(-1)?.at || s.native?.updatedAt || 0;
export const isRunning = (s: Session, running: Set<string>) => running.has(s.id) || active(s);
export const toolName = (id: string) => (Object.hasOwn(TOOLS, id) ? TOOLS[id as keyof typeof TOOLS] : id);

/** Keep project membership authoritative even for a filtered or collapsed tree. */
export function buildInbox(
  data: State,
  running: Set<string>,
  view: View,
  search: string,
  tool: string,
  hits = new Set<string>()
) {
  const needle = search.trim().toLowerCase();
  const matches = (v: string) => v.toLowerCase().includes(needle);
  const bots = new Map(data.bots.map((b) => [b.id, b]));
  const groups = new Map(data.groups.map((g) => [g.id, g]));
  const groupBots = (g?: Group) => [g?.ownerId, ...(g?.memberIds ?? [])].filter(Boolean) as string[];
  const source = (s: Session) =>
    s.native?.agent ??
    (s.kind === 'solo'
      ? s.targetId
      : bots.get(s.kind === 'group' ? (groupBots(groups.get(s.targetId))[0] ?? '') : s.targetId)?.agent);
  const sections = new Map<string, Section>();
  for (const p of data.projects.filter((p) => !p.removed).sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned))) {
    sections.set(p.id, { project: p, sessions: [], groups: [] });
  }
  sections.set('', { sessions: [], groups: [] });
  const sources = new Set<string>();
  const filtered = !!needle || !!tool || view !== 'all';
  const projectMatches = new Set(
    [...sections].filter(([, v]) => v.project && (matches(v.project.name) || matches(v.project.path))).map(([id]) => id)
  );
  const visible: Session[] = [];
  for (const s of data.sessions) {
    const id = s.projectId ?? '';
    const section = sections.get(id);
    if (!section || s.hidden) continue;
    const agent = source(s);
    if (agent) sources.add(agent);
    if ((tool && agent !== tool) || !!s.archived !== (view === 'archived')) continue;
    if (view === 'running' && !isRunning(s, running)) continue;
    if (view === 'groups' && s.kind !== 'group') continue;
    if ((view === 'pinned' || view === 'favorite' || view === 'unread') && !s[view]) continue;
    const target = s.kind === 'group' ? groups.get(s.targetId)?.name : bots.get(s.targetId)?.name;
    if (
      needle &&
      !projectMatches.has(id) &&
      !hits.has(s.id) &&
      !matches([titleOf(s), s.title, s.workspace, target, toolName(agent ?? '')].join(' ')) &&
      !s.messages.some((m) => matches(m.text))
    )
      continue;
    visible.push(s);
  }
  visible.sort((a, b) =>
    view === 'recent'
      ? timestamp(b) - timestamp(a)
      : Number(!!b.pinned) - Number(!!a.pinned) ||
        Number(isRunning(b, running)) - Number(isRunning(a, running)) ||
        timestamp(b) - timestamp(a)
  );
  for (const s of visible) sections.get(s.projectId ?? '')?.sessions.push(s);
  if (view === 'all' || view === 'groups') {
    for (const g of data.groups) {
      const id = g.projectId ?? '';
      if (tool && !groupBots(g).some((id) => bots.get(id)?.agent === tool)) continue;
      if (!needle || projectMatches.has(id) || matches(g.name)) sections.get(id)?.groups.push(g);
    }
  }
  const tree = [...sections.values()].filter(
    (v) =>
      v.sessions.length ||
      v.groups.length ||
      (v.project && (!filtered || (view === 'all' && !tool && projectMatches.has(v.project.id))))
  );
  return { tree, visible, sources: [...sources].sort(), source, filtered };
}
