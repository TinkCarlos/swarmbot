/** Pulls a short human-readable cause (quota, login, rate limit) out of a failed CLI's output. */
export function failureReason(output: string): string {
  const text = output.replace(/\\n/g, '\n').replace(/\\"/g, '"');
  const hit = text.match(
    /[^\n"\\]{0,80}(?:usage limit|limit reached|quota|rate.?limit|too many requests|not logged in|login required|unauthorized|invalid api key)[^\n"\\]{0,120}/i
  );
  const line = hit ? hit[0] : (text.split('\n').map((l) => l.trim()).findLast(Boolean) ?? '');
  // Long token-like runs could be credentials; never echo them.
  return line
    .replace(/(?:Bearer\s+|sk-|ghp_|xox[a-z]-)[A-Za-z0-9._\-+/=]+/gi, '…')
    .replace(/[A-Za-z0-9_-]{32,}/g, '…')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 200);
}

const STATUS_HEADLINE = {
  timeout: '执行超时',
  denied: '权限被拒绝',
  cancelled: '执行已取消',
  failed: '执行失败，请检查 CLI 登录、工作区信任和模型参数',
  completed: '退出异常',
} as const;

export type FailureStatus = keyof typeof STATUS_HEADLINE;

/** Classifies known quota/free-limit errors into a clearer headline than generic CLI failure. */
export function failureHeadline(status: FailureStatus, output: string): string {
  if (status === 'failed') {
    if (/free\s+usage\s+limit|FreeUsageLimitError|provider\.free-limit/i.test(output)) {
      return '免费额度已用尽，请切换模型或配置自有 Provider';
    }
    if (/QuotaExceeded|quota\s+exceeded|usage\s+limit/i.test(output)) {
      return '额度已用尽，请切换模型或检查账号配额';
    }
  }
  return STATUS_HEADLINE[status];
}
