// One thread of the modeler. Number 0 answers messages, the others help it.

import { parentPort, workerData } from "node:worker_threads";
import { Wasi } from "./wasi.js";

/** What the threads share: whether the program is set up, how many tasks there were, how many of them helpers have
    asked for, and a ring of tasks, each with its number and an argument for the program. */
const STARTED = 0, GIVEN = 1, ASKED = 2, RING = 3;
/** More than the program ever starts: one task for each helper, which it keeps. */
const RING_SIZE = 64;
export const STATE_SIZE = RING + 2 * RING_SIZE;
const place = (task) => RING + 2 * (task % RING_SIZE);

/** Leaves a task for the next free helper, and returns its number. This must not wait for anyone: the program holds a
    lock meanwhile, which helpers need to finish what they did before. */
function spawn(state, argument) {
  const task = Atomics.add(state, GIVEN, 1) + 1;
  const at = place(task);
  state[at + 1] = argument;
  Atomics.store(state, at, task);
  Atomics.notify(state, at);
  return task;
}

/** Runs the program. If it breaks down, the error tells what it said about that. */
export function explained(wasi, run) {
  try {
    return run();
  } catch (error) {
    const lines = wasi.said.split("\n");
    const told = lines.findLast((line) => line.startsWith("create3d broke down"));
    const memory = lines.findLast((line) => line.startsWith("memory allocation of"));
    throw new Error(told?.slice("create3d broke down".length).replace(/^: /, "").trim() ?? memory ?? error.message);
  }
}

function help(state, run) {
  for (;;) {
    const task = Atomics.add(state, ASKED, 1) + 1;
    const at = place(task);
    for (let now; (now = Atomics.load(state, at)) !== task;) Atomics.wait(state, at, now);
    run(task, state[at + 1]);
  }
}

if (workerData?.module) {
  const { folder, module, memory, state, helpers, number } = workerData;
  // The files of one folder are all that the program sees, as "/".
  const wasi = new Wasi(folder);
  wasi.memory = memory;
  // The program takes the first thread that it meets for the main one.
  if (number > 0) Atomics.wait(state, STARTED, 0);
  const { exports } = await WebAssembly.instantiate(module, {
    env: { memory }, wasi_snapshot_preview1: wasi.imports, wasi: { "thread-spawn": (argument) => spawn(state, argument) },
  });
  if (number > 0) help(state, (task, argument) => explained(wasi, () => exports.wasi_thread_start(task, argument)));
  exports._initialize();
  Atomics.store(state, STARTED, 1);
  Atomics.notify(state, STARTED);
  exports.c3d_threads(helpers);
  parentPort.on("message", (text) => {
    const bytes = new TextEncoder().encode(text);
    const at = exports.c3d_message(bytes.length);
    // Memory may grow whenever the program runs, so look it up again each time.
    new Uint8Array(memory.buffer, at, bytes.length).set(bytes);
    const length = explained(wasi, () => exports.c3d_reply());
    parentPort.postMessage(new TextDecoder().decode(new Uint8Array(memory.buffer, exports.c3d_answer(), length).slice()));
  });
}
