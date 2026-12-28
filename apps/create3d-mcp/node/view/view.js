// The model in the chat: turn it, play its animation, move its sliders.

import { Drawing } from "./draw.js";
import { ask, call, connect, on, tell } from "./host.js";
import { Scene, unzip } from "./scene.js";

const $ = (id) => document.getElementById(id);
const canvas = $("canvas");
const view = { azimuth: 35, elevation: 24, zoom: 1, time: 0 };
let drawing, scene, clip = null, playing = false;
let project = null, host = {};

const note = (text) => {
  $("note").textContent = text;
  $("note").hidden = !text;
};
const fail = (error) => note(error.message);

// Drawing ----------------------------------------------------------------------

let due = false;
function refresh() {
  if (due) return;
  due = true;
  requestAnimationFrame(() => {
    due = false;
    const sharp = Math.min(devicePixelRatio || 1, 2);
    const [width, height] = [canvas.clientWidth, canvas.clientHeight].map((v) => Math.max(1, Math.round(v * sharp)));
    if (canvas.width !== width || canvas.height !== height) Object.assign(canvas, { width, height });
    drawing?.draw(view);
  });
}

let last = 0;
function step(now) {
  if (!playing || !clip) return;
  view.time = (view.time + Math.min(0.1, (now - last) / 1000)) % clip.duration;
  last = now;
  $("time").value = view.time / clip.duration;
  refresh();
  requestAnimationFrame(step);
}
function play(on) {
  playing = on && clip !== null;
  $("play").textContent = playing ? "Pause" : "Play";
  last = performance.now();
  if (playing) requestAnimationFrame(step);
}

async function choose(name) {
  clip = scene.clips.find((clip) => clip.name === name) ?? scene.clips[0] ?? null;
  view.time = clip ? view.time % clip.duration : 0;
  await drawing.show(scene, clip);
  $("player").hidden = !clip;
  refresh();
}

// The model --------------------------------------------------------------------

/** Get the model as it is now, in pieces, since apps limit how much one answer may hold. */
async function load() {
  const first = await call("view_data", { project });
  const rest = await Promise.all(Array.from({ length: first.parts - 1 }, (_, i) =>
    call("view_data", { project, id: first.id, part: i + 1 })));
  const pieces = [first, ...rest].map(({ data }) => Uint8Array.from(atob(data), (c) => c.charCodeAt(0)));
  const bytes = new Uint8Array(await new Blob(pieces).arrayBuffer());
  scene = new Scene(await unzip(bytes));
  if (!scene.meshes.some((pieces) => pieces.length)) throw new Error("There is nothing to see in this project yet.");
  // The first animation is that of the model shown.
  await choose(clip?.name ?? first.about.animation);
  $("clip").hidden = scene.clips.length < 2;
  $("clip").replaceChildren(...scene.clips.map(({ name }) => new Option(name, name, false, name === clip.name)));
  makeSliders(first.about);
}

function makeSliders({ model, parameters }) {
  $("sliders").replaceChildren(...parameters.map(([name, value]) => {
    const [low, high] = value === 0 ? [-1, 1] : [value * 0.6, value * 1.4].sort((a, b) => a - b);
    const unit = 10 ** Math.floor(Math.log10((high - low) / 50));
    const input = Object.assign(document.createElement("input"), { type: "range", min: low, max: high, step: "any" });
    input.value = value;
    const output = Object.assign(document.createElement("output"), { textContent: value });
    const label = document.createElement("label");
    label.append(name, output, input);
    const chosen = () => Number((Math.round(input.value / unit) * unit).toPrecision(6));
    input.addEventListener("input", () => { output.textContent = chosen(); });
    input.addEventListener("change", () => change(model, name, chosen()));
    return label;
  }));
}

async function change(model, name, value) {
  $("sliders").inert = true;
  note("Building");
  try {
    await call("view_change", { project, model, parameters: { [name]: value } });
    await load();
    note("");
    // So that Claude knows without having to look. It is told again when it uses the project.
    if (host.hostCapabilities?.updateModelContext) {
      ask("ui/update-model-context", { content: [{ type: "text", text: `In the view of project \`${project}\`, the user set the parameter \`${name}\` of model \`${model}\` to ${value}. The project has this change already.` }] }).catch(() => {});
    }
  } catch (error) {
    // Show the values that hold.
    await load().catch(() => {});
    fail(error);
  } finally {
    $("sliders").inert = false;
  }
}

// Input ------------------------------------------------------------------------

const fingers = new Map();
const apart = () => {
  const [a, b] = [...fingers.values()];
  return Math.hypot(a.x - b.x, a.y - b.y);
};
canvas.addEventListener("pointerdown", (event) => {
  fingers.set(event.pointerId, { x: event.clientX, y: event.clientY });
  canvas.setPointerCapture(event.pointerId);
});
canvas.addEventListener("pointermove", (event) => {
  const before = fingers.get(event.pointerId);
  if (!before) return;
  const now = { x: event.clientX, y: event.clientY };
  if (fingers.size === 2) {
    const start = apart();
    fingers.set(event.pointerId, now);
    zoom(apart() / start);
  } else {
    fingers.set(event.pointerId, now);
    turn((before.x - now.x) * 0.5, (now.y - before.y) * 0.4);
  }
});
for (const end of ["pointerup", "pointercancel"]) canvas.addEventListener(end, (event) => fingers.delete(event.pointerId));
canvas.addEventListener("wheel", (event) => {
  // In the middle of a chat, the wheel is for the chat. Pinching a touchpad counts as Ctrl.
  if (!event.ctrlKey && !document.body.classList.contains("fullscreen")) return;
  event.preventDefault();
  zoom(Math.exp(-event.deltaY * (event.ctrlKey ? 0.01 : 0.0015)));
}, { passive: false });
canvas.addEventListener("keydown", (event) => {
  const moves = {
    ArrowLeft: () => turn(10, 0), ArrowRight: () => turn(-10, 0), ArrowUp: () => turn(0, 6), ArrowDown: () => turn(0, -6),
    "+": () => zoom(1.2), "=": () => zoom(1.2), "-": () => zoom(1 / 1.2),
  };
  if (!moves[event.key] || event.ctrlKey || event.metaKey) return;
  event.preventDefault();
  moves[event.key]();
});
function turn(azimuth, elevation) {
  view.azimuth = (view.azimuth + azimuth) % 360;
  view.elevation = Math.max(-20, Math.min(85, view.elevation + elevation));
  refresh();
}
function zoom(factor) {
  view.zoom = Math.max(0.5, Math.min(8, view.zoom * factor));
  refresh();
}

$("play").addEventListener("click", () => play(!playing));
$("time").addEventListener("input", () => {
  play(false);
  view.time = $("time").value * clip.duration * 0.9999;
  refresh();
});
$("clip").addEventListener("change", () => choose($("clip").value).catch(fail));
$("large").addEventListener("click", async () => {
  const mode = document.body.classList.contains("fullscreen") ? "inline" : "fullscreen";
  try {
    dress({ displayMode: (await ask("ui/request-display-mode", { mode })).mode });
  } catch (error) {
    fail(error);
  }
});

// The chat app -----------------------------------------------------------------

/** Follow the app's looks, or what changed about them. */
function dress({ theme, styles, displayMode, availableDisplayModes }) {
  if (theme) document.documentElement.style.colorScheme = theme;
  for (const [name, value] of Object.entries(styles?.variables ?? {})) {
    if (value) document.documentElement.style.setProperty(name, value);
  }
  if (availableDisplayModes) $("large").hidden = !availableDisplayModes.includes("fullscreen");
  if (displayMode) {
    document.body.classList.toggle("fullscreen", displayMode === "fullscreen");
    $("large").ariaLabel = displayMode === "fullscreen" ? "Smaller" : "Larger";
  }
  refresh();
}

on("ui/notifications/host-context-changed", dress);
on("ui/notifications/tool-input", ({ arguments: input }) => { project ??= input?.project ?? null; });
on("ui/notifications/tool-cancelled", () => note("Stopped"));
on("ui/notifications/tool-result", async ({ isError, structuredContent }) => {
  if (isError) return note("There is no model to show.");
  // The name as the server has it.
  project = structuredContent?.project ?? project;
  try {
    await load();
    note("");
  } catch (error) {
    fail(error);
  }
});
on("ui/resource-teardown", () => play(false));

const watch = new ResizeObserver(() => {
  refresh();
  if (document.body.classList.contains("fullscreen")) return;
  tell("ui/notifications/size-changed", { width: Math.ceil(document.body.scrollWidth), height: Math.ceil(document.body.getBoundingClientRect().height) });
});
canvas.addEventListener("webglcontextlost", () => note("The graphics were interrupted. Ask Claude to show the model again."));

try {
  drawing = new Drawing(canvas);
} catch (error) {
  fail(error);
  on("ui/notifications/tool-result", () => {});
}
host = await connect();
dress(host.hostContext ?? {});
watch.observe(document.body);
