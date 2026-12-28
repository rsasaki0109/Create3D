// Talks to the chat app that shows this view, as the MCP Apps extension describes:
// JSON-RPC messages to and from the parent window.

let ids = 0;
const waiting = new Map();
const listeners = {};

function send(message) {
  parent.postMessage({ jsonrpc: "2.0", ...message }, "*");
}

export function ask(method, params) {
  const id = ++ids;
  return new Promise((resolve, reject) => {
    waiting.set(id, { resolve, reject });
    send({ id, method, params });
  });
}

export const tell = (method, params = {}) => send({ method, params });
/** Call `run` with the parameters of each such message. */
export const on = (method, run) => { listeners[method] = run; };

addEventListener("message", ({ source, data }) => {
  if (source !== parent || data?.jsonrpc !== "2.0") return;
  if (data.method === undefined) {
    const { resolve, reject } = waiting.get(data.id) ?? {};
    waiting.delete(data.id);
    if (data.error) reject?.(new Error(data.error.message));
    else resolve?.(data.result);
    return;
  }
  const known = listeners[data.method];
  if (data.id === undefined) known?.(data.params ?? {});
  else if (known || data.method === "ping") send({ id: data.id, result: known?.(data.params ?? {}) ?? {} });
  else send({ id: data.id, error: { code: -32601, message: "method not found" } });
});

/** Say hello. Returns what the host can do and how it looks. */
export async function connect() {
  const answer = await ask("ui/initialize", {
    protocolVersion: "2026-01-26",
    appInfo: { name: "create3d-view", version: "1" },
    appCapabilities: { availableDisplayModes: ["inline", "fullscreen"] },
  });
  tell("ui/notifications/initialized");
  return answer;
}

/** Run a tool of this view's server. Returns the data it made for the view. */
export async function call(name, input) {
  const { isError, content, structuredContent } = await ask("tools/call", { name, arguments: input });
  if (isError) throw new Error(content?.find(({ type }) => type === "text")?.text ?? "That did not work.");
  if (!structuredContent) throw new Error("This app did not pass on the model.");
  return structuredContent;
}
