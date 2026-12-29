// One thread of the modeler. Number 0 answers messages, the others help it.

import { parentPort, workerData } from "node:worker_threads";
import { Wasi } from "./wasi.js";

/** What threads know of each other: for each, whether it is free, and the work for it. */
export const STATE_SIZE = 3;
const FREE = 0, TAKEN = 1, READY = 2;
/** The first thread needs no state of its own. Its place holds the number of the last task, counts who got free, and
    tells whether the program is set up. */
const LAST_TASK = 0, FREED = 1, STARTED = 2;

/** Gives work to a free helper, and returns the number of the task. The program never asks for more than there are. */
function spawn(state, argument) {
  for (;;) {
    const freed = Atomics.load(state, FREED);
    for (let at = STATE_SIZE; at < state.length; at += STATE_SIZE) {
      if (Atomics.compareExchange(state, at, FREE, TAKEN) !== FREE) continue;
      const task = Atomics.add(state, LAST_TASK, 1) + 1;
      state[at + 1] = task;
      state[at + 2] = argument;
      Atomics.store(state, at, READY);
      Atomics.notify(state, at);
      return task;
    }
    // A helper may be done for the program, but not back here yet.
    if (Atomics.wait(state, FREED, freed, 10_000) === "timed-out") return -1;
  }
}

function help(state, at, run) {
  for (;;) {
    for (let now; (now = Atomics.load(state, at)) !== READY;) Atomics.wait(state, at, now);
    run(state[at + 1], state[at + 2]);
    Atomics.store(state, at, FREE);
    Atomics.add(state, FREED, 1);
    Atomics.notify(state, FREED);
  }
}

if (workerData?.module) {
  const { folder, module, memory, state, number } = workerData;
  // The files of one folder are all that the program sees, as "/".
  const wasi = new Wasi(folder);
  wasi.memory = memory;
  // The program takes the first thread that it meets for the main one.
  if (number > 0) Atomics.wait(state, STARTED, 0);
  const { exports } = await WebAssembly.instantiate(module, {
    env: { memory }, wasi_snapshot_preview1: wasi.imports, wasi: { "thread-spawn": (argument) => spawn(state, argument) },
  });
  if (number > 0) help(state, number * STATE_SIZE, exports.wasi_thread_start);
  exports._initialize();
  Atomics.store(state, STARTED, 1);
  Atomics.notify(state, STARTED);
  exports.c3d_threads(state.length / STATE_SIZE);
  parentPort.on("message", (text) => {
    const bytes = new TextEncoder().encode(text);
    const at = exports.c3d_message(bytes.length);
    // Memory may grow whenever the program runs, so look it up again each time.
    new Uint8Array(memory.buffer, at, bytes.length).set(bytes);
    const length = exports.c3d_reply();
    parentPort.postMessage(new TextDecoder().decode(new Uint8Array(memory.buffer, exports.c3d_answer(), length).slice()));
  });
}
