// Reads what ../pack.js made, and moves the parts. Knows nothing about how it is drawn.

const NORMAL_STEPS = 2047;

export async function unzip(bytes) {
  const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream("gzip"));
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

export class Scene {
  constructor(bytes) {
    const length = new DataView(bytes.buffer, bytes.byteOffset).getUint32(0, true);
    const about = JSON.parse(new TextDecoder().decode(bytes.subarray(4, 4 + length)));
    const get = ([start, size]) => bytes.slice(4 + length + start, 4 + length + start + size);
    const floats = (place) => new Float32Array(get(place).buffer);
    this.materials = about.materials;
    this.pictures = about.pictures.map(({ type, data }) => ({ type, bytes: get(data) }));
    this.meshes = about.meshes.map((pieces) => pieces.map((piece) => ({
      material: piece.material,
      positions: measured(get(piece.position.data), piece.position, 3),
      normals: unfolded(sums(get(piece.normal), 2, 3)),
      uvs: piece.uv && measured(get(piece.uv.data), piece.uv, 2),
      corners: sums(get(piece.index), 1, 4),
    })));
    this.nodes = about.nodes.map((node) => ({ children: [], translation: [0, 0, 0], rotation: [0, 0, 0, 1], scale: [1, 1, 1], ...node }));
    this.roots = about.roots;
    this.clips = about.clips.map(({ name, tracks }) => {
      const read = tracks.map((track) => ({ ...track, times: floats(track.times), values: floats(track.values) }));
      return { name, tracks: read, duration: Math.max(0, ...read.map(({ times }) => times.at(-1))) };
    });
  }

  /** Where each node is at a time, as matrices with the columns one after another. */
  pose(clip, time) {
    const local = this.nodes.map(({ translation, rotation, scale }) => ({ translation, rotation, scale }));
    for (const track of clip?.tracks ?? []) local[track.node][track.path] = valueAt(track, time);
    const world = Array(this.nodes.length);
    const visit = (index, parent) => {
      const own = matrix(local[index]);
      world[index] = parent ? times(parent, own) : own;
      for (const child of this.nodes[index].children) visit(child, world[index]);
    };
    for (const root of this.roots) visit(root, null);
    return world;
  }

  /** The box around all parts, throughout an animation. */
  bounds(clip) {
    const boxes = this.meshes.map((pieces) => {
      const box = emptyBox();
      for (const { positions } of pieces) for (let i = 0; i < positions.length; i += 3) grow(box, positions.subarray(i, i + 3));
      return box;
    });
    const all = emptyBox();
    const moments = clip ? 24 : 1;
    for (let moment = 0; moment < moments; moment++) {
      this.pose(clip, (clip?.duration ?? 0) * moment / moments).forEach((m, index) => {
        const box = boxes[this.nodes[index].mesh];
        if (!box || box.low[0] > box.high[0]) return;
        for (let corner = 0; corner < 8; corner++) {
          grow(all, moved(m, [0, 1, 2].map((axis) => (corner >> axis & 1 ? box.high : box.low)[axis])));
        }
      });
    }
    return all;
  }
}

const emptyBox = () => ({ low: [Infinity, Infinity, Infinity], high: [-Infinity, -Infinity, -Infinity] });
function grow(box, point) {
  for (let axis = 0; axis < 3; axis++) {
    if (point[axis] < box.low[axis]) box.low[axis] = point[axis];
    if (point[axis] > box.high[axis]) box.high[axis] = point[axis];
  }
}

function sums(bytes, width, planes) {
  const count = bytes.length / planes;
  const result = new Uint32Array(count);
  for (let i = 0; i < count; i++) {
    let coded = 0;
    for (let plane = 0; plane < planes; plane++) coded += bytes[plane * count + i] * 2 ** (plane * 8);
    result[i] = (coded % 2 ? -(coded + 1) / 2 : coded / 2) + (i < width ? 0 : result[i - width]);
  }
  return result;
}

const measured = (bytes, { low, step }, width) =>
  Float32Array.from(sums(bytes, width, 3), (value, i) => low[i % width] + value * step[i % width]);

function unfolded(folded) {
  const result = new Float32Array(folded.length / 2 * 3);
  for (let i = 0; i < folded.length / 2; i++) {
    let x = folded[i * 2] / NORMAL_STEPS * 2 - 1, y = folded[i * 2 + 1] / NORMAL_STEPS * 2 - 1;
    const z = 1 - Math.abs(x) - Math.abs(y);
    if (z < 0) [x, y] = [(1 - Math.abs(y)) * (x < 0 ? -1 : 1), (1 - Math.abs(x)) * (y < 0 ? -1 : 1)];
    const length = Math.hypot(x, y, z);
    result.set([x / length, y / length, z / length], i * 3);
  }
  return result;
}

function valueAt({ path, step, times, values }, time) {
  const width = path === "rotation" ? 4 : 3;
  const at = (i) => values.subarray(i * width, (i + 1) * width);
  let next = 0, end = times.length;
  while (next < end) {
    const middle = (next + end) >> 1;
    if (times[middle] <= time) next = middle + 1;
    else end = middle;
  }
  if (next === 0) return at(0);
  if (step || next === times.length) return at(next - 1);
  const share = (time - times[next - 1]) / (times[next] - times[next - 1]);
  const [a, b] = [at(next - 1), at(next)];
  // Rotations go the short way round. Keys are close, so a straight line does.
  const sign = width === 4 && a.reduce((sum, v, i) => sum + v * b[i], 0) < 0 ? -1 : 1;
  const mixed = Array.from(a, (v, i) => v + (b[i] * sign - v) * share);
  if (width === 3) return mixed;
  const length = Math.hypot(...mixed);
  return mixed.map((v) => v / length);
}

function matrix({ translation: t, rotation: [x, y, z, w], scale: [a, b, c] }) {
  return [
    (1 - 2 * (y * y + z * z)) * a, 2 * (x * y + z * w) * a, 2 * (x * z - y * w) * a, 0,
    2 * (x * y - z * w) * b, (1 - 2 * (x * x + z * z)) * b, 2 * (y * z + x * w) * b, 0,
    2 * (x * z + y * w) * c, 2 * (y * z - x * w) * c, (1 - 2 * (x * x + y * y)) * c, 0,
    t[0], t[1], t[2], 1,
  ];
}

export function times(a, b) {
  const result = Array(16).fill(0);
  for (let column = 0; column < 4; column++) for (let row = 0; row < 4; row++) {
    for (let k = 0; k < 4; k++) result[column * 4 + row] += a[k * 4 + row] * b[column * 4 + k];
  }
  return result;
}

const moved = (m, [x, y, z]) => [0, 1, 2].map((row) => m[row] * x + m[4 + row] * y + m[8 + row] * z + m[12 + row]);
