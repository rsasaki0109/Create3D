// Runs the modeler, a WebAssembly module, on threads of its own: one that answers, and
// helpers that it shares its work with. All of them use the same memory.

import { readFile } from "node:fs/promises";
import { availableParallelism } from "node:os";
import { Worker } from "node:worker_threads";
import { STATE_SIZE } from "./thread.js";

const MOST_THREADS = 16;
/** In pages of 64 KiB. The module declares the same sizes, see build.sh.

    It starts with 1 GiB, more than most models need, because it must not grow while several threads work: V8 tells
    the other threads late, and until then their `memory.copy` and `memory.fill` in the new part fail as "out of
    bounds". Memory that is not used yet costs nothing but addresses. */
const MEMORY = { initial: 16384, maximum: 65536, shared: true };

export class Engine {
  #folder;
  #module;
  #threads = [];
  /** The question being worked on. */
  #waiting = null;

  constructor(folder) { this.#folder = folder; }

  /** Asks one question at a time, in JSON. Gives the answer, or "" if there is none. */
  async ask(line) {
    this.#module ??= await WebAssembly.compile(await readFile(new URL("create3d-mcp.wasm", import.meta.url)));
    if (!this.#threads.length) this.#start();
    return new Promise((resolve, reject) => {
      this.#waiting = { resolve, reject };
      this.#threads[0].postMessage(line);
    });
  }

  #start() {
    const count = Math.min(availableParallelism(), MOST_THREADS);
    const shared = {
      folder: this.#folder, module: this.#module, helpers: count, memory: new WebAssembly.Memory(MEMORY),
      state: new Int32Array(new SharedArrayBuffer(4 * STATE_SIZE)),
    };
    const threads = this.#threads = Array.from({ length: count + 1 }, (_, number) =>
      new Worker(new URL("thread.js", import.meta.url), { workerData: { ...shared, number } }));
    threads[0].on("message", (text) => {
      this.#waiting?.resolve(text);
      this.#waiting = null;
    });
    // When one thread breaks down, the others would wait for it forever.
    const stop = (error) => {
      if (this.#threads !== threads) return;
      this.#threads = [];
      for (const thread of threads) thread.terminate();
      this.#waiting?.reject(error);
      this.#waiting = null;
    };
    for (const thread of threads) {
      thread.on("error", stop);
      thread.on("exit", () => stop(new Error("it ended")));
    }
  }
}
