// Only inspect text blocks. Never serialize the surrounding tool payload or attachment.
const internalTag =
  /<(?:file|attachment|system-reminder|tool_result|tool_response|local-command-stdout|environment_context|ide_opened_file|ide_selection)\b/i;
const controlMessage =
  /^(?:<(?:local-command-[\w-]+|command-[\w-]+|task-notification|permissions instructions|turn_aborted|subagent_notification|user_instructions|image)\b|# AGENTS\.md instructions\b)/i;
const credentialPatterns = [
  /-----BEGIN [\w ]*PRIVATE KEY-----|data:[^,\s]*;base64,/i,
  /\b(?:sk-[\w-]{12,}|gh[pousr]_[\w-]{12,}|github_pat_\w+|xox[baprs]-[\w-]+|AKIA[A-Z0-9]{16}|eyJ[\w-]+\.[\w-]+\.[\w-]+)/i,
  /:\/\/[^/@\s]+@|\b(?:bearer|basic)\s+[\w+/=.~-]{8,}|--(?:password|token|api-key|secret)\s+\S/i,
  /(?:password|passwd|pwd|secret|token|access[_-]?key|api[_-]?key|authorization|cookie|密码|口令|密钥|令牌)["']?\s*(?:[:=：]|是|为)\s*\S/i,
];
export function clean(value: unknown) {
  const s = typeof value === 'string' ? value.trim() : '';
  if (!s || internalTag.test(s) || controlMessage.test(s) || /[A-Za-z0-9+/]{512}/.test(s)) return '';
  if (credentialPatterns.some((pattern) => pattern.test(s))) return '[已隐藏可能含凭据或附件的内容]';
  return s;
}

const leadingSessionId =
  /^(?:(?:codex|claude|pi|cursor|opencode|antigravity|acp|sdk|ide)\s*:\s*(?:[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}|[0-9a-f]{8,32}|ses_[a-zA-Z0-9_-]+)|[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}|ses_[a-zA-Z0-9_-]+)(?:[\s,;:：|·—-]+|$)/i;
const sessionIdPlaceholder =
  /^(?:(?:antigravity|codex|claude(?:\s+code)?|cursor|opencode|pi)\s+[0-9a-f]{6,32}|[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}|ses_[a-zA-Z0-9_-]+|(?:sdk|ide):[0-9a-f-]+)$/i;

function stripSessionId(value: string): string {
  let s = value.trim().replace(/\s+/g, ' ');
  while (leadingSessionId.test(s)) {
    s = s.replace(leadingSessionId, '').trim();
  }
  return !s || sessionIdPlaceholder.test(s) ? '' : s;
}

export function firstMessageText(messages: ReadonlyArray<{ role: string; text: string }>): string {
  for (const m of messages) {
    if (m.role === 'user' && stripSessionId(clean(m.text))) return m.text;
  }
  for (const m of messages) {
    if (stripSessionId(clean(m.text))) return m.text;
  }
  return '';
}

export function cleanTitle(title: unknown, ...fallbacks: unknown[]) {
  const candidates = [title, ...fallbacks];
  let chosen = '';
  for (const candidate of candidates) {
    const stripped = stripSessionId(clean(candidate));
    if (stripped) {
      chosen = stripped;
      break;
    }
  }
  if (!chosen) {
    for (let i = candidates.length - 1; i >= 0; i--) {
      const raw = clean(candidates[i]);
      if (raw) {
        chosen = raw;
        break;
      }
    }
  }
  return Array.from(chosen.slice(0, 160))
    .slice(0, 80)
    .join('')
    .replace(/\s+/g, ' ');
}

export function readFailure(error: unknown): string {
  const { code, errcode, message } = (error ?? {}) as { code?: string; errcode?: number; message?: string };
  if (code === 'ENOENT') return '不存在';
  if (code === 'EACCES' || code === 'EPERM' || errcode === 3 || errcode === 23) return '无读取权限';
  if (
    code === 'ERR_UNKNOWN_BUILTIN_MODULE' ||
    /no such (table|column|function)|unsupported version/i.test(message ?? '')
  )
    return '版本不受支持';
  const badFormat =
    /^(Invalid (?:timestamp|time|metadata|session|composer|varint|field)|Unknown format|Missing message|malformed JSON|(?:header|entry|timestamp|metadata|branch|rollback)$)/i;
  if (error instanceof SyntaxError || errcode === 26 || errcode === 11 || badFormat.test(message ?? ''))
    return '格式不受支持或数据损坏';
  return '无法安全读取或验证';
}
