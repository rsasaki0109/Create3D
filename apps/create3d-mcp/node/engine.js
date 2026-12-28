// Runs the WebAssembly module on its own thread. It sees the files of one folder as "/".

import { readFileSync } from "node:fs";
import { parentPort, workerData } from "node:worker_threads";
import { Wasi } from "./wasi.js";

const wasi = new Wasi(workerData.folder);
const { instance } = await WebAssembly.instantiate(readFileSync(new URL("create3d-mcp.wasm", import.meta.url)),
  { wasi_snapshot_preview1: wasi.imports });
const { memory, c3d_message, c3d_reply, c3d_answer } = instance.exports;
wasi.memory = memory;

/** Answers with JSON text, or with "" if there is nothing to answer. */
parentPort.on("message", (text) => {
  const bytes = new TextEncoder().encode(text);
  const at = c3d_message(bytes.length);
  // Memory may move whenever Rust runs, so look it up again each time.
  new Uint8Array(memory.buffer, at, bytes.length).set(bytes);
  const length = c3d_reply();
  parentPort.postMessage(new TextDecoder().decode(new Uint8Array(memory.buffer, c3d_answer(), length)));
});
