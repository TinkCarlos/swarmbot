/*
MIT License

Copyright (c) 2026 TinkCarlos

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

*/

// adapters/pi-bridge.ts
function piZeroGrokBridge(pi) {
  const url = process.env.ZEROGROK_BRIDGE_URL?.trim();
  const token = process.env.ZEROGROK_BRIDGE_TOKEN?.trim();
  const timeoutRaw = Number(process.env.ZEROGROK_BRIDGE_TIMEOUT_SEC ?? "300");
  delete process.env.ZEROGROK_BRIDGE_URL;
  delete process.env.ZEROGROK_BRIDGE_TOKEN;
  delete process.env.ZEROGROK_BRIDGE_TIMEOUT_SEC;
  if (!url || !token || typeof pi.registerMcpServer !== "function") return;
  const timeout = Number.isFinite(timeoutRaw) && timeoutRaw > 0 ? timeoutRaw : 300;
  pi.registerMcpServer("zerogrok", {
    url,
    headers: { Authorization: `Bearer ${token}` },
    exposure: "direct",
    timeout,
    description: "ZeroGrok peer bot collaboration and handoff tools"
  });
}
export {
  piZeroGrokBridge as default
};
