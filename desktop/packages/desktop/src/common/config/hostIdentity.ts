export const HOST_NAME = 'SwarmBot Fusion';
export const HOST_ID = 'com.swarmbot.fusion';
export const HOST_KEY = 'swarmbot-fusion';

export function hostSuffix(packaged: boolean): string {
  if (packaged) return '';
  return process.env.AIONUI_MULTI_INSTANCE === '1' ? '-dev-2' : '-dev';
}

export function testDataRoot(): string | undefined {
  const root = process.env.AIONUI_E2E_TEST === '1' ? process.env.AIONUI_E2E_USER_DATA_DIR : undefined;
  if (process.env.AIONUI_E2E_TEST === '1' && (!root?.trim() || !root.startsWith('/'))) {
    throw new Error('An isolated absolute user data directory is required for desktop tests');
  }
  return root;
}
