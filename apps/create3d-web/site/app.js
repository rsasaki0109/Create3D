import { setUpChat } from "./chat.js";
import { pack, unpack } from "./link.js";
import { Live } from "./live.js";

const SAMPLES = { radio: "Radio", walker: "Walker", engine: "Engine", planetary: "Planetary gear", clock: "Clock", stacker: "Stacker", quadcopter: "Quadcopter", arm: "Arm", vise: "Vise", "bored-cube": "Bored cube" };
const SIZE = 512;
const LIGHT_PATHS = 128;
/** Resolution while a slider moves. */
const ROUGH = 48;

/** Set if this page follows a project that Claude works on; see apps/create3d-mcp/node. */
const live = Live.find(location.hash);
const PUBLIC_PAGE = "https://rsasaki0109.github.io/Create3D/";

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
/** The first puts models together, draws drafts, and puts pictures together; the others trace light. */
const helpers = Array.from({ length: threads }, () => new Helper());
const [lead, ...tracers] = helpers;

const state = { azimuth: 35, elevation: 24, time: 0, clip: null, playing: false, name: "model" };
/** Goes up when what is shown is out of date. */
let version = 0;
let building = false;
/** Whether there is a model to look at. */
let built = false;
/** Goes up when another model is opened. */
let opened = 0;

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
  if (drafting || building || !built) return;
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
      const { output } = await lead.ask({ do: "develop", quick: paths < LIGHT_PATHS });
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

let lastJob = Promise.resolve();

/** Run `job` once earlier ones are done, and then show the model. */
function inTurn(job) {
  version++;
  const run = async () => {
    building = true;
    try {
      return await job();
    } finally {
      building = false;
      refresh();
    }
  };
  const done = lastJob.then(run);
  lastJob = done.catch(() => {});
  return done;
}

/** Build the recipe in the text field. `rough` is quicker, for moving sliders. */
function build(rough = false) {
  wanted = { rough };
  return inTurn(async () => {
    // Only the newest state matters; an earlier turn may have built it already.
    if (!wanted) return;
    ({ rough } = wanted);
    wanted = null;
    if (!rough) say("Building");
    try {
      if (!live) await buildOnce($("recipe").value, rough);
      else if (!rough) await buildLive($("recipe").value);
      // A quick look at what the project will become. Not possible with what is not here.
      else if (live.alone) await buildOnce($("recipe").value, true);
    } catch (error) {
      fail(error);
    }
  });
}

/** Build `text` and put it in the text field if that works. Throws if not. */
function tryRecipe(text) {
  const current = opened;
  return inTurn(async () => {
    say("Building");
    const answer = await buildOnce(text, false);
    if (current === opened) {
      $("recipe").value = text;
      makeSliders();
      markSample(null);
    }
    return answer;
  });
}

async function buildOnce(text, rough) {
  let recipe;
  try {
    recipe = JSON.parse(text);
  } catch (error) {
    throw new Error(`This is not valid JSON: ${error.message}`);
  }
  if (rough) recipe.resolution = Math.min(ROUGH, recipe.resolution ?? ROUGH);
  await meshTogether(recipe);
  const { answer, files } = await lead.send({ request: { do: "build", recipe }, takeFiles: true });
  await present({ ...answer, name: recipe.name }, files);
  if (!rough) report(answer.parts);
  return answer;
}

/** Have all threads mesh the parts that `lead` does not know yet. */
async function meshTogether(recipe) {
  const { answer: { missing } } = await lead.ask({ do: "plan", recipe });
  if (missing.length < 2) return;
  const work = async (helper) => {
    while (missing.length) {
      const { output } = await helper.ask({ do: "mesh", recipe, part: missing.shift() });
      await lead.ask({ do: "keep" }, output);
    }
  };
  // Where this fails, building tells why.
  await Promise.allSettled(helpers.map(work));
}

/** Show a model that was built. `lead` has the files already. */
async function present({ name, animations }, files) {
  built = true;
  $("problem").hidden = true;
  const clip = animations[0] ?? null;
  if (startTime !== null || clip?.name !== state.clip?.name) {
    const time = clip ? Math.max(0, Math.min(startTime ?? 0, clip.duration * 0.9999)) : 0;
    state.time = time;
    $("time").value = clip ? time / clip.duration : 0;
    startTime = null;
  }
  state.clip = clip;
  state.name = name;
  $("play").hidden = $("time").hidden = !clip;
  if (!clip) state.playing = false;
  const open = { do: "open", animation: clip?.name ?? null };
  await Promise.all([lead.ask(open), ...tracers.map((helper) => helper.send({ files, request: open }))]);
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
      number(part.volume * 1e6, 2), number(part.triangles, 0), part.watertight === false ? "no" : "yes"];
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

/** Counts the models that were asked for. */
let asked = 0;

function markSample(name) {
  for (const button of $("samples").children) button.ariaPressed = String(button.dataset.name === name);
}

async function openRecipe(text) {
  opened++;
  chat.reset();
  await showRecipe(text);
}

async function showRecipe(text) {
  $("recipe").value = text;
  $("recipe").scrollTop = 0;
  makeSliders();
  await build();
}

async function openSample(name) {
  const turn = ++asked;
  // The address would otherwise still name another model.
  if (location.hash) history.replaceState(null, "", location.pathname + location.search);
  markSample(name);
  const response = await fetch(`recipes/${name}.json`);
  if (!response.ok) throw new Error(`The sample could not be loaded (${response.status})`);
  const text = await response.text();
  await started;
  // Another one may have been chosen in the meantime.
  if (turn === asked) await openRecipe(text);
}

/** Open the model in the page's address. Returns false if there is none. */
async function openLink() {
  const shared = await unpack(location.hash);
  if (!shared) return false;
  asked++;
  markSample(null);
  state.playing = false;
  state.azimuth = shared.azimuth % 360;
  state.elevation = limitElevation(shared.elevation);
  startTime = shared.time;
  await openRecipe(shared.recipe);
  return true;
}

// A project that Claude works on ------------------------------------------------

/** The recipe as the project has it. */
let saved = null;

async function buildLive(text) {
  if (!live.project) throw new Error("There is no model yet.");
  let recipe;
  try {
    recipe = JSON.parse(text);
  } catch (error) {
    throw new Error(`This is not valid JSON: ${error.message}`);
  }
  await live.build(recipe);
  saved = text;
  await loadLive();
}

/** Show the project as it is now. */
async function loadLive() {
  const { files, about } = await live.load();
  await lead.send({ files });
  await present({ name: about.model ?? about.project, animations: about.animations }, files);
  report(about.parts);
  $("project").textContent = about.project;
  const recipe = about.recipe ?? "";
  // Do not throw away what someone is typing.
  const typed = saved !== null && $("recipe").value !== saved;
  if (!typed) {
    // Keep the layout if only that differs.
    if (saved === null || !sameJson(saved, recipe)) {
      $("recipe").value = recipe;
      makeSliders();
    }
    saved = $("recipe").value;
  } else if (!sameJson(saved, recipe)) {
    fail(new Error("Claude changed the model while you were editing. Your text is still here; Build would replace Claude's change with it."));
  }
}

function sameJson(a, b) {
  try {
    return JSON.stringify(JSON.parse(a)) === JSON.stringify(JSON.parse(b));
  } catch {
    return a === b;
  }
}

/** Follow the project for as long as the page is open. */
async function follow() {
  document.body.classList.add("live");
  $("about").textContent = "This page shows what Claude is working on. Your changes here are saved to the project.";
  $("live").hidden = false;
  for (let lost = false; ;) {
    try {
      const news = await live.news();
      if (lost) $("problem").hidden = true;
      lost = false;
      if (news.project && news.version !== live.version) {
        if (news.project !== live.project) [saved, startTime] = [null, 0];
        await inTurn(loadLive);
      }
    } catch (error) {
      fail(error);
      lost = true;
      await new Promise((resolve) => setTimeout(resolve, 2000));
    }
  }
}

// Claude -----------------------------------------------------------------------

/** A canvas as base64 text of a PNG. */
async function png(canvas) {
  const blob = await new Promise((resolve) => canvas.toBlob(resolve, "image/png"));
  const reader = new FileReader();
  await new Promise((resolve, reject) => {
    reader.onload = resolve;
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob);
  });
  return reader.result.slice(reader.result.indexOf(",") + 1);
}

/** Drafts from several sides in one picture. */
async function look(views) {
  const size = views.length > 4 ? 320 : 400;
  const columns = Math.ceil(Math.sqrt(views.length));
  const sheet = Object.assign(document.createElement("canvas"),
    { width: columns * size, height: Math.ceil(views.length / columns) * size });
  for (const [i, { azimuth, elevation, time = 0 }] of views.entries()) {
    const shot = {
      azimuth: azimuth % 360,
      elevation: Math.max(-89, Math.min(89, elevation)),
      time: Math.max(0, Math.min(time, (state.clip?.duration ?? 0) * 0.9999)),
      size,
    };
    const { output } = await lead.ask({ do: "draft", shot });
    const picture = new ImageData(new Uint8ClampedArray(output.buffer), size, size);
    sheet.getContext("2d").putImageData(picture, (i % columns) * size, Math.floor(i / columns) * size);
  }
  return png(sheet);
}

const chat = setUpChat({
  recipe: () => $("recipe").value,
  picture: () => png($("canvas")),
  build: tryRecipe,
  look,
  checkMotion: async (animated) => {
    const animation = animated ? state.clip?.name ?? null : null;
    return (await lead.ask({ do: "check_motion", animation })).answer;
  },
  restore: showRecipe,
  /** Keep the model from being changed by two at once. */
  lock: (on) => {
    for (const id of ["samples", "sliders", "recipe", "build"]) $(id).inert = on;
  },
});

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
  let link;
  try {
    const shared = await pack({ recipe: $("recipe").value, ...view });
    // The address of a live page works on this computer only.
    if (live) link = PUBLIC_PAGE + shared;
    else {
      history.replaceState(null, "", shared);
      link = location.href;
    }
  } catch (error) {
    fail(error);
    return;
  }
  let told = "Link copied";
  try {
    await navigator.clipboard.writeText(link);
  } catch {
    told = live ? "Could not copy" : "Copy it from the address bar";
  }
  $("share").textContent = told;
  clearTimeout(restore);
  restore = setTimeout(() => { $("share").textContent = "Copy link"; }, 2500);
});
addEventListener("hashchange", () => (live ? location.reload() : openLink().catch(fail)));

// Start ------------------------------------------------------------------------

$("samples").append(...Object.entries(SAMPLES).map(([name, title]) => {
  const button = Object.assign(document.createElement("button"), { type: "button", textContent: title });
  button.dataset.name = name;
  button.addEventListener("click", () => openSample(name).catch(fail));
  return button;
}));

/** Open the model in the address, or else a sample. */
async function openFirst() {
  // A sample can be chosen while the page still starts.
  if (asked) return;
  try {
    if (await openLink()) return;
  } catch (error) {
    await openSample("radio");
    fail(error);
    return;
  }
  await openSample("radio");
}

const started = (async () => {
  const module = await WebAssembly.compileStreaming(fetch("create3d.wasm"));
  await Promise.all(helpers.map((helper) => helper.send({ load: module })));
})();
try {
  await started;
  if (live) follow();
  else await openFirst();
} catch (error) {
  fail(error);
  say("Could not start");
}
