// Draws a scene with WebGL: one lamp with soft shadows, light from all around, reflections
// of a simple studio, and a floor that only shows the shadow.

import { times } from "./scene.js";

const SHADOW_SIZE = 2048;

const VERTEX = `#version 300 es
layout(location=0) in vec3 position; layout(location=1) in vec3 normal; layout(location=2) in vec2 uv;
uniform mat4 world, camera, lamp;
out vec3 at, facing; out vec2 tile; out vec4 lit;
void main() {
  vec4 p = world * vec4(position, 1.0);
  at = p.xyz; tile = uv; lit = lamp * p;
  facing = transpose(inverse(mat3(world))) * normal;
  gl_Position = camera * p;
}`;

const SHADOW = `
uniform highp sampler2DShadow shadows; uniform vec3 toLamp;
in vec4 lit;
float light(float slope) {
  vec3 p = lit.xyz * 0.5 + 0.5;
  if (any(lessThan(p, vec3(0.0))) || any(greaterThan(p, vec3(1.0)))) return 1.0;
  p.z -= 0.0008 + 0.003 * slope;
  float turn = fract(52.9829 * fract(dot(gl_FragCoord.xy, vec2(0.06711, 0.00584)))) * 6.283, sum = 0.0;
  for (int i = 0; i < 20; i++) {
    float angle = float(i) * 2.39996 + turn, far = sqrt((float(i) + 0.5) / 20.0) * 0.011;
    sum += texture(shadows, vec3(p.xy + far * vec2(cos(angle), sin(angle)), p.z));
  }
  return sum / 20.0;
}`;

const FRAGMENT = `#version 300 es
precision highp float;
${SHADOW}
in vec3 at, facing; in vec2 tile;
uniform vec3 eye, color, emissive; uniform float metallic, roughness; uniform bool textured; uniform sampler2D picture;
out vec4 result;
vec3 studio(vec3 d, float blur) {
  vec3 around = mix(vec3(0.42, 0.41, 0.40), vec3(0.98, 1.0, 1.05), smoothstep(-0.5 - blur, 0.6 + blur, d.y));
  float edge = 0.04 + blur * 0.7;
  float above = smoothstep(0.75 - edge, 0.75 + edge, d.y);
  float side = smoothstep(0.8 - edge, 0.8 + edge, dot(d, normalize(vec3(-0.8, 0.35, 0.5))));
  return around * 0.75 + (above * 1.3 + side * 1.6) * (1.0 - blur * 0.75);
}
void main() {
  vec3 n = normalize(facing), v = normalize(eye - at);
  if (dot(n, v) < 0.0 && !gl_FrontFacing) n = -n;
  vec3 base = color * (textured ? texture(picture, tile).rgb : vec3(1.0));
  float rough = clamp(roughness, 0.05, 1.0), a = rough * rough;
  vec3 h = normalize(v + toLamp);
  float nl = max(dot(n, toLamp), 0.0), nv = max(dot(n, v), 0.001), nh = max(dot(n, h), 0.0);
  vec3 mirror = mix(vec3(0.04), base, metallic);
  vec3 fresnel = mirror + (1.0 - mirror) * pow(1.0 - max(dot(v, h), 0.0), 5.0);
  float d = nh * nh * (a * a - 1.0) + 1.0, k = a * 0.5;
  float shine = a * a / (3.1416 * d * d) / (4.0 * (nl * (1.0 - k) + k) * (nv * (1.0 - k) + k));
  vec3 flat_ = base * (1.0 - metallic);
  vec3 direct = (flat_ * (1.0 - fresnel) / 3.1416 + fresnel * min(shine, 40.0)) * nl * light(1.0 - nl) * 3.2;
  vec3 rim = mirror + (max(vec3(1.0 - rough), mirror) - mirror) * pow(1.0 - nv, 5.0);
  vec3 all = flat_ * studio(n, 1.0) * 0.62 + rim * studio(reflect(-v, n), rough);
  vec3 c = direct + all + emissive * 1.6;
  c = c * (1.0 + c * 0.1) / (1.0 + c * 0.42);
  result = vec4(pow(c, vec3(1.0 / 2.2)), 1.0);
}`;

const FLOOR = `#version 300 es
precision highp float;
${SHADOW}
in vec2 tile; in vec3 at;
out vec4 result;
void main() {
  float dark = (1.0 - light(0.0)) * 0.34 * smoothstep(1.0, 0.45, length(tile));
  result = vec4(vec3(0.10, 0.11, 0.15) * dark, dark);
}`;
const NOTHING = `#version 300 es
precision mediump float;
in vec4 lit; in vec3 at, facing; in vec2 tile;
void main() {}`;

export class Drawing {
  #gl; #programs; #pieces = []; #pictures = []; #depth; #target; #floor; #scene; #clip; #fit;

  /** Throws if the browser cannot do this. */
  constructor(canvas) {
    const gl = this.#gl = canvas.getContext("webgl2", { antialias: true, alpha: true });
    if (!gl) throw new Error("3D graphics are not available here.");
    this.#programs = { part: this.#program(FRAGMENT), floor: this.#program(FLOOR), depth: this.#program(NOTHING) };
    this.#depth = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, this.#depth);
    gl.texStorage2D(gl.TEXTURE_2D, 1, gl.DEPTH_COMPONENT24, SHADOW_SIZE, SHADOW_SIZE);
    for (const [name, value] of [["COMPARE_MODE", gl.COMPARE_REF_TO_TEXTURE], ["MIN_FILTER", gl.LINEAR], ["MAG_FILTER", gl.LINEAR], ["WRAP_S", gl.CLAMP_TO_EDGE], ["WRAP_T", gl.CLAMP_TO_EDGE]]) {
      gl.texParameteri(gl.TEXTURE_2D, gl[`TEXTURE_${name}`], value);
    }
    this.#target = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, this.#target);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.TEXTURE_2D, this.#depth, 0);
    gl.enable(gl.DEPTH_TEST);
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    this.#floor = this.#piece({
      positions: new Float32Array([-1, 0, -1, -1, 0, 1, 1, 0, -1, 1, 0, 1]), normals: new Float32Array(12).fill(1),
      uvs: new Float32Array([-1, -1, -1, 1, 1, -1, 1, 1]), corners: new Uint32Array([0, 1, 2, 2, 1, 3]),
    });
  }

  #program(fragment) {
    const gl = this.#gl, program = gl.createProgram();
    for (const [type, source] of [[gl.VERTEX_SHADER, VERTEX], [gl.FRAGMENT_SHADER, fragment]]) {
      const shader = gl.createShader(type);
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(shader) ?? "graphics are lost");
      gl.attachShader(program, shader);
    }
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(program) ?? "graphics are lost");
    const count = gl.getProgramParameter(program, gl.ACTIVE_UNIFORMS);
    const places = Object.fromEntries(Array.from({ length: count }, (_, i) => {
      const { name } = gl.getActiveUniform(program, i);
      return [name, gl.getUniformLocation(program, name)];
    }));
    return { program, places };
  }

  #piece({ positions, normals, uvs, corners, material }) {
    const gl = this.#gl, layout = gl.createVertexArray(), buffers = [];
    const fill = (target, values) => {
      buffers.push(gl.createBuffer());
      gl.bindBuffer(target, buffers.at(-1));
      gl.bufferData(target, values, gl.STATIC_DRAW);
    };
    gl.bindVertexArray(layout);
    for (const [i, [values, width]] of [[positions, 3], [normals, 3], [uvs, 2]].entries()) {
      if (!values) continue;
      fill(gl.ARRAY_BUFFER, values);
      gl.enableVertexAttribArray(i);
      gl.vertexAttribPointer(i, width, gl.FLOAT, false, 0, 0);
    }
    fill(gl.ELEMENT_ARRAY_BUFFER, corners);
    gl.bindVertexArray(null);
    return { layout, buffers, count: corners.length, material };
  }

  /** Take a scene, in place of the one before. */
  async show(scene, clip) {
    const gl = this.#gl;
    const images = await Promise.all(scene.pictures.map(({ type, bytes }) => createImageBitmap(new Blob([bytes], { type }), { colorSpaceConversion: "none" })));
    for (const { layout, buffers } of this.#pieces.flat()) {
      gl.deleteVertexArray(layout);
      buffers.forEach((buffer) => gl.deleteBuffer(buffer));
    }
    this.#pictures.forEach((picture) => gl.deleteTexture(picture));
    this.#pictures = images.map((image) => {
      const picture = gl.createTexture();
      gl.bindTexture(gl.TEXTURE_2D, picture);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.SRGB8_ALPHA8, gl.RGBA, gl.UNSIGNED_BYTE, image);
      gl.generateMipmap(gl.TEXTURE_2D);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
      const sharp = gl.getExtension("EXT_texture_filter_anisotropic");
      if (sharp) gl.texParameterf(gl.TEXTURE_2D, sharp.TEXTURE_MAX_ANISOTROPY_EXT, 8);
      image.close();
      return picture;
    });
    this.#pieces = scene.meshes.map((pieces) => pieces.map((piece) => this.#piece(piece)));
    [this.#scene, this.#clip] = [scene, clip];
    const { low, high } = scene.bounds(clip);
    this.#fit = { low, center: low.map((v, i) => (v + high[i]) / 2), radius: Math.hypot(...high.map((v, i) => v - low[i])) / 2 || 1 };
  }

  /** `zoom` 1 shows everything. Angles in degrees. */
  draw({ azimuth, elevation, zoom, time }) {
    const gl = this.#gl;
    if (!this.#scene || gl.isContextLost()) return;
    const { center, radius, low } = this.#fit;
    const world = this.#scene.pose(this.#clip, time);
    const { width, height } = gl.canvas;
    const angle = 0.5, slope = Math.tan(angle / 2) * Math.min(1, width / height);
    const distance = radius / Math.sin(Math.atan(slope)) / zoom;
    const eye = along(center, azimuth, elevation, distance);
    const near = Math.max(distance - radius * 6, distance * 0.02);
    const camera = times(perspective(slope * Math.max(1, width / height), slope * Math.max(1, height / width), near, distance + radius * 6), look(eye, center));
    const lampAt = along(center, -38, 52, radius * 3);
    const lamp = times(flat(radius * 1.75, radius * 0.5, radius * 6), look(lampAt, center));
    const toLamp = lampAt.map((v, i) => (v - center[i]) / (radius * 3));

    const use = ({ program, places }, view) => {
      gl.useProgram(program);
      gl.uniformMatrix4fv(places.camera, false, view);
      if (places.lamp) gl.uniformMatrix4fv(places.lamp, false, lamp);
      if (places.toLamp) gl.uniform3fv(places.toLamp, toLamp);
      if (places.shadows) gl.uniform1i(places.shadows, 0);
      return places;
    };
    const pieces = (places, dress) => this.#scene.nodes.forEach(({ mesh }, node) => {
      if (mesh === undefined || !world[node]) return;
      gl.uniformMatrix4fv(places.world, false, world[node]);
      for (const { layout, count, material } of this.#pieces[mesh]) {
        dress?.(this.#scene.materials[material]);
        gl.bindVertexArray(layout);
        gl.drawElements(gl.TRIANGLES, count, gl.UNSIGNED_INT, 0);
      }
    });

    gl.bindFramebuffer(gl.FRAMEBUFFER, this.#target);
    gl.viewport(0, 0, SHADOW_SIZE, SHADOW_SIZE);
    gl.clear(gl.DEPTH_BUFFER_BIT);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, null);
    pieces(use(this.#programs.depth, lamp));

    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.viewport(0, 0, width, height);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    gl.bindTexture(gl.TEXTURE_2D, this.#depth);
    const places = use(this.#programs.part, camera);
    gl.uniform3fv(places.eye, eye);
    gl.uniform1i(places.picture, 1);
    pieces(places, ({ color, metallic, roughness, emissive, picture } = { color: [0.7, 0.7, 0.7], metallic: 0, roughness: 0.5, emissive: [0, 0, 0] }) => {
      gl.uniform3fv(places.color, color);
      gl.uniform3fv(places.emissive, emissive);
      gl.uniform1f(places.metallic, metallic);
      gl.uniform1f(places.roughness, roughness);
      gl.uniform1i(places.textured, picture !== undefined);
      gl.activeTexture(gl.TEXTURE1);
      gl.bindTexture(gl.TEXTURE_2D, picture === undefined ? null : this.#pictures[picture]);
      gl.activeTexture(gl.TEXTURE0);
    });

    const wide = radius * 3;
    const floor = use(this.#programs.floor, camera);
    gl.uniformMatrix4fv(floor.world, false, [wide, 0, 0, 0, 0, 1, 0, 0, 0, 0, wide, 0, center[0], low[1] - radius * 0.002, center[2], 1]);
    // From below, the floor would only be in the way.
    if (eye[1] > low[1]) {
      gl.enable(gl.BLEND);
      gl.bindVertexArray(this.#floor.layout);
      gl.drawElements(gl.TRIANGLES, 6, gl.UNSIGNED_INT, 0);
      gl.disable(gl.BLEND);
    }
    gl.bindVertexArray(null);
  }
}

/** The point at a distance from another, in the direction that Create3D's views mean. */
function along(from, azimuth, elevation, distance) {
  const [a, e] = [azimuth, elevation].map((degrees) => degrees * Math.PI / 180);
  return [from[0] + Math.sin(a) * Math.cos(e) * distance, from[1] + Math.sin(e) * distance, from[2] + Math.cos(a) * Math.cos(e) * distance];
}

const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const unit = (a) => a.map((v) => v / Math.hypot(...a));

function look(eye, target) {
  const z = unit(eye.map((v, i) => v - target[i])), x = unit(cross([0, 1, 0], z)), y = cross(z, x);
  return [x[0], y[0], z[0], 0, x[1], y[1], z[1], 0, x[2], y[2], z[2], 0, -dot(x, eye), -dot(y, eye), -dot(z, eye), 1];
}

const perspective = (x, y, near, far) =>
  [1 / x, 0, 0, 0, 0, 1 / y, 0, 0, 0, 0, -(far + near) / (far - near), -1, 0, 0, -2 * far * near / (far - near), 0];

const flat = (half, near, far) =>
  [1 / half, 0, 0, 0, 0, 1 / half, 0, 0, 0, 0, -2 / (far - near), 0, 0, 0, -(far + near) / (far - near), 1];
