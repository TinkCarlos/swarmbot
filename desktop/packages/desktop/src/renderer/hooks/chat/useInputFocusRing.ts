export const useInputFocusRing = () => {
  return {
    activeBorderColor: 'var(--primary)',
    inactiveBorderColor: 'var(--border-special)',
    activeShadow: 'var(--mira-shadow-composer-active), 0 0 0 2px color-mix(in oklab, var(--primary) 12%, transparent)',
  };
};
