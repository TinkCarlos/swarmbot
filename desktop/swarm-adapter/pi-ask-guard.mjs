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

// adapters/pi-ask-guard.ts
var READ_ONLY_TOOLS = /* @__PURE__ */ new Set(["read", "grep", "find", "ls"]);
function readAllowedBridgeTools() {
  const raw = process.env.PI_BOT_ALLOWED_BRIDGE_TOOLS ?? "";
  delete process.env.PI_BOT_ALLOWED_BRIDGE_TOOLS;
  const out = /* @__PURE__ */ new Set();
  for (const entry of raw.split(",")) {
    const trimmed = entry.trim();
    if (trimmed.startsWith("mcp__zerogrok__")) {
      out.add(trimmed);
    }
  }
  return out;
}
function consumePermissionMode() {
  const raw = process.env.PI_BOT_PERMISSION_MODE;
  if (raw === void 0) return void 0;
  delete process.env.PI_BOT_PERMISSION_MODE;
  return raw;
}
function piAskGuard(pi) {
  let cachedMode = consumePermissionMode();
  let cachedAllowedTools = process.env.PI_BOT_ALLOWED_BRIDGE_TOOLS !== void 0 ? readAllowedBridgeTools() : void 0;
  pi.on("tool_call", async (event) => {
    if (cachedMode === void 0) {
      cachedMode = consumePermissionMode();
    } else {
      delete process.env.PI_BOT_PERMISSION_MODE;
    }
    if (cachedAllowedTools === void 0 && process.env.PI_BOT_ALLOWED_BRIDGE_TOOLS !== void 0) {
      cachedAllowedTools = readAllowedBridgeTools();
    } else {
      delete process.env.PI_BOT_ALLOWED_BRIDGE_TOOLS;
    }
    const mode = cachedMode ?? "ask";
    const allowedBridgeTools = cachedAllowedTools ?? /* @__PURE__ */ new Set();
    const toolName = typeof event?.toolName === "string" && event.toolName.trim() ? event.toolName.trim() : "unknown";
    if (mode === "chat") {
      return {
        block: true,
        reason: `[CHAT_TOOL_BLOCKED] Tool "${toolName}" is blocked in chat mode.`,
        terminate: true
      };
    }
    if (mode === "plan") {
      if (READ_ONLY_TOOLS.has(toolName) || allowedBridgeTools.has(toolName)) return;
      return {
        block: true,
        reason: `[PLAN_WRITE_BLOCKED] Tool "${toolName}" is blocked in plan mode (read-only).`,
        terminate: true
      };
    }
    if (mode === "ask") {
      if (READ_ONLY_TOOLS.has(toolName) || allowedBridgeTools.has(toolName)) return;
      return {
        block: true,
        reason: `[ASK_APPROVAL_REQUIRED] Tool "${toolName}" requires explicit user approval in ask mode.`,
        terminate: true
      };
    }
    return {
      block: true,
      reason: `[UNKNOWN_MODE_BLOCKED] Tool "${toolName}" is blocked because permission mode "${mode}" is not permitted in pi-ask-guard.`,
      terminate: true
    };
  });
}
export {
  piAskGuard as default
};
