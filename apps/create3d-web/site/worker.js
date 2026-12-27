// One WebAssembly instance on its own thread. Answers messages in order.

import { Create3D } from "./create3d.js";

let c3d;

onmessage = async ({ data: { id, load, files, takeFiles, request, input } }) => {
  try {
    if (load) c3d = await Create3D.load(load);
    if (files) c3d.files = files;
    const result = request ? c3d.call(request, input) : {};
    if (takeFiles) result.files = c3d.files;
    postMessage({ id, ...result }, result.output ? [result.output.buffer] : []);
  } catch (error) {
    postMessage({ id, error: error.message });
  }
};
