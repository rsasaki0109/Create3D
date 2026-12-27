// Calls into the WebAssembly module; see src/lib.rs. Works in browsers and in Node.

import { Wasi } from "./wasi.js";

export class Create3D {
  #wasi = new Wasi();
  #exports;

  static async load(module) {
    const self = new Create3D();
    const imports = { wasi_snapshot_preview1: self.#wasi.imports };
    const instance = await WebAssembly.instantiate(module, imports);
    self.#exports = instance.exports;
    self.#wasi.memory = instance.exports.memory;
    return self;
  }

  /** The project's files, for handing them to another instance. */
  get files() { return this.#wasi.files; }
  set files(files) { this.#wasi.files = files; }

  /** Send a request; see `Request` in src/session.rs. Throws if it cannot be done. */
  call(request, input = new Uint8Array(0)) {
    const c3d = this.#exports;
    // Memory may move whenever Rust runs, so look it up again each time.
    const put = (at, bytes) => new Uint8Array(c3d.memory.buffer, at, bytes.length).set(bytes);
    const text = new TextEncoder().encode(JSON.stringify(request));
    put(c3d.c3d_request(text.length), text);
    put(c3d.c3d_input(input.length), input);
    const ok = c3d.c3d_call();
    const get = (at, length) => new Uint8Array(c3d.memory.buffer, at, length).slice();
    const answer = JSON.parse(
      new TextDecoder().decode(get(c3d.c3d_answer(), c3d.c3d_answer_length())));
    if (!ok) throw new Error(answer);
    return { answer, output: get(c3d.c3d_output(), c3d.c3d_output_length()) };
  }
}
