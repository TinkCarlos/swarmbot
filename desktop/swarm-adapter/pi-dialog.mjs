const blank = () => ({ render: () => [], invalidate() {} });

// Pi runs its own selector. The embedded editor has no prompt or shell submission path.
export default function inlineDialog(pi) {
  const name = process.env.SWARM_PI_DIALOG;
  delete process.env.SWARM_PI_DIALOG;
  if (!name) return;
  pi.on('input', () => ({ action: 'handled' }));
  pi.on('user_bash', () => ({
    result: { output: '', exitCode: 1, cancelled: true, truncated: false },
  }));

  let opened = false;
  pi.on('session_start', (_event, ctx) => {
    const fail = () => {
      process.stdout.write('\x1b]9751;swarm-pi-failed\x07');
      ctx.shutdown();
    };
    ctx.ui.setHeader(blank);
    ctx.ui.setFooter(blank);
    let active = false;
    let focused = false;
    let cancelled = false;
    ctx.ui.onTerminalInput((data) => {
      cancelled = data === '\x1b' || data === '\x03';
    });
    const editor = {
      ...blank(),
      get focused() {
        return focused;
      },
      set focused(value) {
        focused = value;
        // Completing sign-in or logout can return focus while Pi still syncs credentials.
        if (!active || !value || !cancelled) return;
        // A nested selector can briefly return focus before the next one mounts.
        setImmediate(() => {
          if (focused) ctx.shutdown();
        });
      },
      getText: () => '',
      setText() {},
      handleInput(data) {
        if (data === '\x1b' || data === '\x03') ctx.shutdown();
      },
    };
    ctx.ui.setEditorComponent(() => editor);
    if (opened || typeof editor.onSubmit !== 'function') {
      fail();
      return;
    }
    opened = true;
    // Wait until Pi has finished binding its UI, then invoke its real command handler once.
    setImmediate(async () => {
      try {
        const action = editor.onSubmit('/' + name);
        active = true;
        process.stdout.write('\x1b]9751;swarm-pi-dialog\x07');
        await action;
      } catch {
        fail();
      }
    });
  });
}
