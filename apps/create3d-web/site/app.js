import { pack, unpack } from "./link.js";

const SAMPLES = { radio: "Radio", walker: "Walker", stacker: "Stacker", quadcopter: "Quadcopter", arm: "Arm", "bored-cube": "Bored cube" };
const SIZE = 512;
const LIGHT_PATHS = 128;
/** Resolution while a slider moves. */
const ROUGH = 48;

const $ = (id) => document.getElementById(id);
const context = $("canvas").getContext("2d");

/** A web worker whose calls return promises. */
class Helper {
  #worker = new Worker("worker.js", { type: "module" });
  #waiting = new Map();
  #next = 0;

  constructor() {
    this.#worker.onmessage = ({ data }) => {
      const { resolve, reject } = this.#waiting.get(data.id);
      this.#waiting.delete(data.id);
      if (data.error === undefined) resolve(data);
      else reject(new Error(data.error));
    };
    this.#worker.onerror = (event) => {
      for (const { reject } of this.#waiting.values()) reject(new Error(event.message ?? "worker failed"));
      this.#waiting.clear();
    };
  }

  send(message, transfer = []) {
    const id = this.#next++;
    this.#worker.postMessage({ id, ...message }, transfer);
    return new Promise((resolve, reject) => this.#waiting.set(id, { resolve, reject }));
  }

  ask(request, input) {
    return this.send({ request, input }, input ? [input.buffer] : []);
  }
}

const threads = Math.max(2, Math.min(8, navigator.hardwareConcurrency || 4));
/** The first builds, draws drafts, and puts pictures together; the others trace light. */
const helpers = Array.from({ length: threads }, () => new Helper());
const [lead, ...tracers] = helpers;

const state = { azimuth: 35, elevation: 24, time: 0, clip: null, playing: false, name: "model" };
/** Goes up when what is shown is out of date. */
let version = 0;
let building = false;

const say = (text) => { $("status").textContent = text; };

function show(pixels) {
  const size = Math.sqrt(pixels.length / 4);
  if ($("canvas").width !== size) $("canvas").width = $("canvas").height = size;
  context.putImageData(new ImageData(new Uint8ClampedArray(pixels.buffer), size, size), 0, 0);
}

const shot = (size) => ({ azimuth: state.azimuth, elevation: state.elevation, time: state.time, size });

// Pictures ---------------------------------------------------------------------

let draftSize = 384;
let drafting = false;

/** Draw a draft now, and a studio picture once things are still. */
async function refresh() {
  version++;
  if (drafting || building) return;
  drafting = true;
  let drawn;
  try {
    do {
      drawn = version;
      const start = performance.now();
      const { output } = await lead.ask({ do: "draft", shot: shot(state.playing || held ? draftSize : SIZE) });
      if (building) return;
      show(output);
      const took = performance.now() - start;
      if (state.playing || held) draftSize = took > 70 ? 256 : took < 25 ? 384 : draftSize;
      say("Draft");
    } while (drawn !== version);
  } catch (error) {
    fail(error);
    return;
  } finally {
    drafting = false;
  }
  if ($("studio").checked && !state.playing && !held) expose(drawn).catch(fail);
}

/** Trace light on all threads, showing the picture as it gets better. */
async function expose(of) {
  const current = () => of === version && !building;
  const start = performance.now();
  const request = { do: "stage", shot: shot(SIZE), floor: $("floor").checked };
  await Promise.all(helpers.map((helper) => helper.ask(request)));
  let next = 0, done = 0, due = 4;
  const trace = async (helper) => {
    while (current() && next < LIGHT_PATHS) {
      const from = next;
      const to = next = Math.min(LIGHT_PATHS, from + 2);
      const { output: film } = await helper.ask({ do: "expose", from, to });
      if (!current()) return;
      const adding = lead.ask({ do: "add" }, film);
      done += to - from;
      const paths = done;
      if (paths < due && paths < LIGHT_PATHS) continue;
      while (due <= paths) due *= 2;
      await adding;
      const { output } = await lead.ask({ do: "develop" });
      if (!current()) return;
      show(output);
      const seconds = ((performance.now() - start) / 1000).toFixed(1);
      say(`${paths} of ${LIGHT_PATHS} light paths per pixel, ${seconds} s`);
    }
  };
  await Promise.all(tracers.map(trace));
}

// Model ------------------------------------------------------------------------

let wanted = null;
/** Where in the animation the next model starts, if a link says so. */
let startTime = null;

/** Build the recipe in the text field. `rough` is quicker, for moving sliders. */
async function build(rough = false) {
  wanted = { rough };
  version++;
  if (building) return;
  building = true;
  try {
    while (wanted) {
      const { rough } = wanted;
      wanted = null;
      if (!rough) say("Building");
      await buildOnce(rough);
    }
  } catch (error) {
    fail(error);
    say("Not built; this is the last model that worked");
    return;
  } finally {
    building = false;
  }
  refresh();
}

async function buildOnce(rough) {
  let recipe;
  try {
    recipe = JSON.parse($("recipe").value);
  } catch (error) {
    throw new Error(`This is not valid JSON: ${error.message}`);
  }
  if (rough) recipe.resolution = Math.min(ROUGH, recipe.resolution ?? ROUGH);
  const { answer, files } = await lead.send({ request: { do: "build", recipe }, takeFiles: true });
  $("problem").hidden = true;
  const clip = answer.animations[0] ?? null;
  if (startTime !== null || clip?.name !== state.clip?.name) {
    const time = clip ? Math.max(0, Math.min(startTime ?? 0, clip.duration * 0.9999)) : 0;
    state.time = time;
    $("time").value = clip ? time / clip.duration : 0;
    startTime = null;
  }
  state.clip = clip;
  state.name = recipe.name;
  $("play").hidden = $("time").hidden = !clip;
  if (!clip) state.playing = false;
  const open = { do: "open", animation: clip?.name ?? null };
  await Promise.all([lead.ask(open), ...tracers.map((helper) => helper.send({ files, request: open }))]);
  if (!rough) report(answer.parts);
}

function fail(error) {
  $("problem").textContent = error.message;
  $("problem").hidden = false;
}

function report(parts) {
  const number = (value, digits) => value.toLocaleString("en", { maximumFractionDigits: digits });
  $("parts").replaceChildren(...parts.map((part) => {
    const row = document.createElement("tr");
    const cells = [part.name, part.size.map((v) => number(v * 1000, 1)).join(" × "),
      number(part.volume * 1e6, 2), number(part.triangles, 0), part.watertight ? "yes" : "no"];
    row.append(...cells.map((text) => Object.assign(document.createElement("td"), { textContent: text })));
    return row;
  }));
  $("warnings").replaceChildren(...parts.flatMap((part) => (part.warnings ?? []).map((text) =>
    Object.assign(document.createElement("li"), { textContent: `${part.name}: ${text}` }))));
}

// Sliders edit the recipe's text in place, which keeps its layout.

/** Where the value of a parameter stands in the text, or null. */
function findParameter(name) {
  const text = $("recipe").value;
  const start = text.search(/"parameters"\s*:\s*\{/);
  if (start < 0) return null;
  const key = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = new RegExp(`("${key}"\\s*:\\s*)(-?[\\d.]+(?:[eE][-+]?\\d+)?)`, "g");
  match.lastIndex = start;
  const found = match.exec(text);
  return found && { from: found.index + found[1].length, length: found[2].length };
}

function makeSliders() {
  let parameters = {};
  try {
    parameters = JSON.parse($("recipe").value).parameters ?? {};
  } catch { /* Building explains what is wrong. */ }
  const numbers = Object.entries(parameters).filter(([, value]) => typeof value === "number");
  $("sliders").replaceChildren(...numbers.map(([name, value]) => {
    const [low, high] = value === 0 ? [-1, 1] : [value * 0.6, value * 1.4].sort((a, b) => a - b);
    const input = Object.assign(document.createElement("input"), { type: "range", id: `slider-${name}` });
    const step = 10 ** Math.floor(Math.log10((high - low) / 50));
    Object.assign(input, { min: low, max: high, step: "any" });
    input.value = value;
    const output = Object.assign(document.createElement("output"), { textContent: value });
    const label = document.createElement("label");
    label.append(name, output, input);
    const change = (rough) => {
      const rounded = Number((Math.round(input.value / step) * step).toPrecision(6));
      const place = findParameter(name);
      if (!place) return;
      output.textContent = rounded;
      $("recipe").setRangeText(String(rounded), place.from, place.from + place.length);
      build(rough);
    };
    input.addEventListener("input", () => change(true));
    input.addEventListener("change", () => change(false));
    return label;
  }));
}

function markSample(name) {
  for (const button of $("samples").children) button.ariaPressed = String(button.dataset.name === name);
}

async function openRecipe(text) {
  $("recipe").value = text;
  $("recipe").scrollTop = 0;
  makeSliders();
  await build();
}

async function openSample(name) {
  // The address would otherwise still name another model.
  if (location.hash) history.replaceState(null, "", location.pathname + location.search);
  markSample(name);
  const response = await fetch(`recipes/${name}.json`);
  if (!response.ok) throw new Error(`The sample could not be loaded (${response.status})`);
  await openRecipe(await response.text());
}

/** Open the model in the page's address. Returns false if there is none. */
async function openLink() {
  const shared = await unpack(location.hash);
  if (!shared) return false;
  markSample(null);
  state.playing = false;
  state.azimuth = shared.azimuth % 360;
  state.elevation = limitElevation(shared.elevation);
  startTime = shared.time;
  await openRecipe(shared.recipe);
  return true;
}

// Input ------------------------------------------------------------------------

let held = null;

$("canvas").addEventListener("pointerdown", (event) => {
  held = { x: event.clientX, y: event.clientY };
  $("canvas").setPointerCapture(event.pointerId);
});
$("canvas").addEventListener("pointermove", (event) => {
  if (!held) return;
  turn((held.x - event.clientX) * 0.5, (event.clientY - held.y) * 0.4);
  held = { x: event.clientX, y: event.clientY };
});
for (const end of ["pointerup", "pointercancel"]) {
  $("canvas").addEventListener(end, () => { held = null; refresh(); });
}
$("canvas").addEventListener("keydown", (event) => {
  const step = { ArrowLeft: [10, 0], ArrowRight: [-10, 0], ArrowUp: [0, 6], ArrowDown: [0, -6] }[event.key];
  if (!step) return;
  event.preventDefault();
  turn(...step);
});

function turn(azimuth, elevation) {
  state.azimuth = (state.azimuth + azimuth) % 360;
  state.elevation = limitElevation(state.elevation + elevation);
  refresh();
}

function limitElevation(degrees) {
  return Math.max(-20, Math.min(85, degrees));
}

$("play").addEventListener("click", () => {
  state.playing = !state.playing;
  $("play").textContent = state.playing ? "Pause" : "Play";
  let last = performance.now();
  const frame = (now) => {
    if (!state.playing || !state.clip) {
      $("play").textContent = "Play";
      refresh();
      return;
    }
    state.time = (state.time + (now - last) / 1000) % state.clip.duration;
    last = now;
    $("time").value = state.time / state.clip.duration;
    refresh();
    requestAnimationFrame(frame);
  };
  if (state.playing) requestAnimationFrame(frame);
});
$("time").addEventListener("input", () => {
  state.playing = false;
  state.time = $("time").value * (state.clip?.duration ?? 0) * 0.9999;
  refresh();
});
for (const id of ["studio", "floor"]) $(id).addEventListener("change", refresh);

$("build").addEventListener("click", () => { makeSliders(); build(); });
$("recipe").addEventListener("keydown", (event) => {
  if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
    makeSliders();
    build();
  }
});

function save(blob, extension) {
  const link = document.createElement("a");
  link.href = URL.createObjectURL(blob);
  link.download = `${state.name}.${extension}`;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 10_000);
}
$("png").addEventListener("click", () => $("canvas").toBlob((blob) => save(blob, "png")));
for (const format of ["glb", "usda"]) {
  $(format).addEventListener("click", async () => {
    try {
      const { output } = await lead.ask({ do: "export", format });
      save(new Blob([output]), format);
    } catch (error) {
      fail(error);
    }
  });
}

let restore = 0;
$("share").addEventListener("click", async () => {
  const { azimuth, elevation, time } = state;
  const round = (value) => Number(value.toFixed(3));
  const view = { azimuth: round(azimuth), elevation: round(elevation), time: round(time) };
  try {
    history.replaceState(null, "", await pack({ recipe: $("recipe").value, ...view }));
  } catch (error) {
    fail(error);
    return;
  }
  let told = "Link copied";
  try {
    await navigator.clipboard.writeText(location.href);
  } catch {
    told = "Copy it from the address bar";
  }
  $("share").textContent = told;
  clearTimeout(restore);
  restore = setTimeout(() => { $("share").textContent = "Copy link"; }, 2500);
});
addEventListener("hashchange", () => openLink().catch(fail));

// Start ------------------------------------------------------------------------

$("samples").append(...Object.entries(SAMPLES).map(([name, title]) => {
  const button = Object.assign(document.createElement("button"), { type: "button", textContent: title });
  button.dataset.name = name;
  button.addEventListener("click", () => openSample(name).catch(fail));
  return button;
}));

try {
  const module = await WebAssembly.compileStreaming(fetch("create3d.wasm"));
  await Promise.all(helpers.map((helper) => helper.send({ load: module })));
  let opened = false;
  try {
    opened = await openLink();
  } catch (error) {
    await openSample("radio");
    fail(error);
    opened = true;
  }
  if (!opened) await openSample("radio");
} catch (error) {
  fail(error);
  say("Could not start");
}
