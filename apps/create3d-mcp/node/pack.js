// Makes a GLB file small enough to be sent to the view in a chat, a few times smaller than
// it was. view/scene.js reads the result: the length of a JSON text as 4 bytes, the text,
// and data that it refers to by [start, length].

import { gzipSync } from "node:zlib";

/** Positions get 16 bits per axis, which is finer than anyone can see. */
const STEPS = 65535;
const NORMAL_STEPS = 2047;

export function pack(glb) {
  const length = glb.readUInt32LE(12);
  const gltf = JSON.parse(glb.subarray(20, 20 + length));
  const data = glb.subarray(28 + length);
  const chunks = [];
  let size = 0;
  const put = (bytes) => {
    chunks.push(bytes);
    size += bytes.length;
    return [size - bytes.length, bytes.length];
  };
  const viewOf = (index) => {
    const { byteOffset = 0, byteLength } = gltf.bufferViews[index];
    return data.subarray(byteOffset, byteOffset + byteLength);
  };
  /** Numbers of an accessor. Create3D writes them without gaps. */
  const read = (index) => {
    const { bufferView, byteOffset = 0, componentType, count, type } = gltf.accessors[index];
    const total = count * { SCALAR: 1, VEC2: 2, VEC3: 3, VEC4: 4 }[type];
    const bytes = viewOf(bufferView).subarray(byteOffset, byteOffset + total * 4);
    const copy = new Uint8Array(bytes).buffer;
    if (componentType === 5126) return new Float32Array(copy);
    if (componentType === 5125) return new Uint32Array(copy);
    throw new Error(`unexpected component type ${componentType}`);
  };

  const pictures = new Map();
  const picture = ({ index }) => {
    const { source } = gltf.textures[index];
    if (!pictures.has(source)) {
      const { bufferView, mimeType } = gltf.images[source];
      pictures.set(source, { type: mimeType, data: put(viewOf(bufferView)) });
    }
    return [...pictures.keys()].indexOf(source);
  };
  const materials = (gltf.materials ?? []).map(({ pbrMetallicRoughness: pbr = {}, emissiveFactor, alphaMode }) => ({
    color: (pbr.baseColorFactor ?? [1, 1, 1]).slice(0, 3),
    metallic: pbr.metallicFactor ?? 1,
    roughness: pbr.roughnessFactor ?? 1,
    opacity: alphaMode === "BLEND" ? pbr.baseColorFactor?.[3] ?? 1 : 1,
    emissive: emissiveFactor ?? [0, 0, 0],
    ...(pbr.baseColorTexture && { picture: picture(pbr.baseColorTexture) }),
  }));

  const meshes = (gltf.meshes ?? []).map(({ primitives }) => primitives
    .filter(({ attributes, mode = 4 }) => mode === 4 && attributes.NORMAL !== undefined)
    .map(({ attributes, indices, material }) => {
      const positions = read(attributes.POSITION);
      const count = positions.length / 3;
      const corners = indices === undefined ? Uint32Array.from({ length: count }, (_, i) => i) : read(indices);
      return {
        count, corners: corners.length, material,
        position: quantized(positions, 3, put),
        normal: put(planes(differences(folded(read(attributes.NORMAL)), 2), 2)),
        ...(attributes.TEXCOORD_0 !== undefined && { uv: quantized(read(attributes.TEXCOORD_0), 2, put) }),
        index: put(planes(differences(corners, 1), 4)),
      };
    }));

  const floats = (values) => put(new Uint8Array(values.buffer));
  const clips = (gltf.animations ?? []).map(({ name, channels, samplers }) => ({
    name,
    tracks: channels.map(({ sampler, target }) => {
      const { input, output, interpolation = "LINEAR" } = samplers[sampler];
      return { node: target.node, path: target.path, step: interpolation === "STEP", times: floats(read(input)), values: floats(read(output)) };
    }),
  }));
  const nodes = gltf.nodes.map(({ name, children, mesh, translation, rotation, scale }) =>
    ({ name, children, mesh, translation, rotation, scale }));
  const text = Buffer.from(JSON.stringify({
    nodes, roots: gltf.scenes[gltf.scene ?? 0].nodes ?? [], meshes, materials, pictures: [...pictures.values()], clips,
  }));
  const head = Buffer.alloc(4);
  head.writeUInt32LE(text.length);
  return gzipSync(Buffer.concat([head, text, ...chunks]), { level: 9 });
}

function quantized(values, width, put) {
  const low = Array(width).fill(Infinity), high = Array(width).fill(-Infinity);
  values.forEach((value, i) => {
    low[i % width] = Math.min(low[i % width], value);
    high[i % width] = Math.max(high[i % width], value);
  });
  const step = low.map((value, i) => (high[i] - value) / STEPS);
  const whole = Uint32Array.from(values, (value, i) => (step[i % width] ? Math.round((value - low[i % width]) / step[i % width]) : 0));
  return { low, step, data: put(planes(differences(whole, width), 2)) };
}

/** Directions as two numbers: the sphere folded onto a square. */
function folded(normals) {
  const result = new Uint32Array(normals.length / 3 * 2);
  for (let i = 0; i < normals.length / 3; i++) {
    let [x, y, z] = normals.subarray(i * 3, i * 3 + 3);
    const sum = Math.abs(x) + Math.abs(y) + Math.abs(z) || 1;
    [x, y, z] = [x / sum, y / sum, z / sum];
    if (z < 0) [x, y] = [(1 - Math.abs(y)) * (x < 0 ? -1 : 1), (1 - Math.abs(x)) * (y < 0 ? -1 : 1)];
    result[i * 2] = Math.round((x + 1) / 2 * NORMAL_STEPS);
    result[i * 2 + 1] = Math.round((y + 1) / 2 * NORMAL_STEPS);
  }
  return result;
}

/** What to add to the number `width` before. Small numbers compress better; the sign is in the last bit. */
function differences(values, width) {
  return Uint32Array.from(values, (value, i) => {
    const difference = value - (values[i - width] ?? 0);
    return difference < 0 ? -difference * 2 - 1 : difference * 2;
  });
}

/** First the low bytes of all numbers, then the next, which repeat more. One more byte holds the sign's bit. */
function planes(values, bytes) {
  const width = bytes === 2 ? 3 : 4;
  const result = new Uint8Array(values.length * width);
  for (let plane = 0; plane < width; plane++) {
    for (let i = 0; i < values.length; i++) result[plane * values.length + i] = values[i] >>> (plane * 8);
  }
  return result;
}
