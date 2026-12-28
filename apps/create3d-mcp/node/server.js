// What stands between the MCP client and the modeler: keeps all files in one folder, and
// brings together what Claude does and what the user does on the live page.

import { mkdir, readFile, readdir, realpath, rm } from "node:fs/promises";
import { homedir } from "node:os";
import path from "node:path";
import { Worker } from "node:worker_threads";
import { pack } from "./pack.js";
import { LivePage } from "./page.js";

/** The extension for views in the chat, "MCP Apps", and the view. */
const APPS = "io.modelcontextprotocol/ui";
const VIEW = { uri: "ui://create3d/view.html", name: "Model", mimeType: "text/html;profile=mcp-app" };
/** Most characters of data in one answer. Claude's apps put aside answers from about 150,000. */
const PORTION = 120_000;

const LIVE_VIEW = {
  name: "live_view",
  title: "Show the model",
  description: "Show the project to the user. In apps that can, this puts a view into the chat, where they can turn " +
    "the model, play its animation, and move sliders for its parameters. It also gives the address of a page on " +
    "their own computer that follows every change, where they can edit the recipe and save files as well. Each call " +
    "adds a view, so call it when there is something new worth seeing, not after every build.",
  inputSchema: {
    type: "object", required: ["project"], additionalProperties: false,
    properties: { project: { type: "string", description: "Project name" } },
  },
  annotations: { readOnlyHint: true, openWorldHint: false },
  _meta: { ui: { resourceUri: VIEW.uri } },
};

/** What only the view in the chat uses. */
const VIEW_TOOLS = [
  {
    name: "view_data",
    title: "Load the model into the view",
    description: "For the view in the chat: the model, packed, in several parts.",
    inputSchema: {
      type: "object", required: ["project"], additionalProperties: false,
      properties: { project: { type: "string" }, id: { type: "string" }, part: { type: "integer" } },
    },
    annotations: { readOnlyHint: true, openWorldHint: false },
  },
  {
    name: "view_change",
    title: "Change the model from the view",
    description: "For the view in the chat: change parameters for the user.",
    inputSchema: {
      type: "object", required: ["project", "model", "parameters"], additionalProperties: false,
      properties: { project: { type: "string" }, model: { type: "string" }, parameters: { type: "object" } },
    },
    annotations: { readOnlyHint: false, destructiveHint: false, openWorldHint: false },
  },
].map((tool) => ({ ...tool, _meta: { ui: { resourceUri: VIEW.uri, visibility: ["app"] } } }));

/** Tools that leave the project as it is. */
const HARMLESS = ["model_get", "scene_list", "render", "check_motion", "export"];

const say = (text) => ({ type: "text", text });
const failed = (message) => ({ content: [say(message)], isError: true });

export class Server {
  #folder;
  /** Ways to write the folder's path, which may lead through links. */
  #names;
  #worker = null;
  /** The call being worked on. */
  #waiting = null;
  #last = Promise.resolve();
  #page;
  /** Per project: the model built last, its measurements, and models the user changed since. */
  #known = new Map();
  /** Whether the client can show a view in the chat. */
  #apps = false;
  /** Packed models that views are loading, by id, oldest first. */
  #packed = new Map();
  #ids = 0;

  static async start(folder) {
    const chosen = path.resolve(folder.replace(/^~(?=$|[\\/])/, homedir()));
    await mkdir(chosen, { recursive: true });
    return new Server(await realpath(chosen), chosen);
  }

  constructor(folder, chosen) {
    this.#folder = folder;
    this.#names = [folder, chosen];
    this.#page = new LivePage({
      load: (project) => this.#inTurn(() => this.#load(project)),
      build: (project, recipe) => this.#inTurn(() => this.#buildForUser(project, recipe)),
    });
  }

  /** Answer a line from the client with a line, or with "" if it needs none. */
  answer(line) {
    return this.#inTurn(async () => {
      let message;
      try {
        message = JSON.parse(line);
      } catch { /* The engine explains what is wrong. */ }
      if (message?.method === "tools/call" && message.id !== undefined) {
        const result = await this.#call(message.params?.name, message.params?.arguments ?? {});
        return JSON.stringify({ jsonrpc: "2.0", id: message.id, ...(result.code ? { error: result } : { result }) });
      }
      if (message?.id !== undefined && message.method?.startsWith("resources/")) {
        return JSON.stringify({ jsonrpc: "2.0", id: message.id, ...(await this.#resources(message)) });
      }
      const text = await this.#ask(line);
      if (!text) return "";
      const reply = JSON.parse(text);
      if (message?.method === "initialize") {
        this.#apps = message.params?.capabilities?.extensions?.[APPS] !== undefined;
        reply.result.capabilities.resources = {};
        reply.result.instructions += ` Here, projects are folders in ${this.#folder}: give a short name such as ` +
          "`desk-lamp` as `project`. Files to import must be in that folder, and exports are written there; give their " +
          "names as `path`. After the first build, and when the work is done, call `live_view` to show it. The user " +
          "can change the model there, so get the current one with `model_get` before you build on it again.";
      }
      if (message?.method === "tools/list") {
        for (const { inputSchema: { properties } } of reply.result.tools) {
          if (properties.project) properties.project.description = "Project name";
        }
        reply.result.tools.push(LIVE_VIEW, ...(this.#apps ? VIEW_TOOLS : []));
      }
      return JSON.stringify(reply);
    });
  }

  /** One thing at a time, since all work on the same files. */
  #inTurn(job) {
    const done = this.#last.then(job);
    this.#last = done.catch(() => {});
    return done;
  }

  async #resources({ method, params }) {
    if (method === "resources/list") return { result: { resources: [VIEW] } };
    if (method === "resources/templates/list") return { result: { resourceTemplates: [] } };
    if (method !== "resources/read") return { error: { code: -32601, message: `method not found: ${method}` } };
    if (params?.uri !== VIEW.uri) return { error: { code: -32002, message: "there is no such resource" } };
    const text = await readFile(new URL("view.html", import.meta.url), "utf8");
    // It has everything in it, so it needs no access to anything else.
    return { result: { contents: [{ uri: VIEW.uri, mimeType: VIEW.mimeType, text, _meta: { ui: { prefersBorder: false } } }] } };
  }

  // Claude's side ---------------------------------------------------------------

  async #call(tool, input) {
    try {
      input = { ...input };
      for (const name of ["project", "path"]) {
        if (typeof input[name] === "string") input[name] = this.#inside(input[name], name);
      }
    } catch (error) {
      return failed(error.message);
    }
    const { project } = input;
    if (tool === "live_view") {
      if (typeof project !== "string" || !(await this.#exists(project))) {
        return failed(`There is no project \`${project}\`; build something first.`);
      }
      const address = await this.#page.show(project);
      const words = this.#apps ? "The model is in the chat now, where the user can turn it. The same on a full page, " +
        "with the recipe and files to save:" : "Give the user this link:";
      return {
        content: [say(`${words} ${address}\nThe link works on this computer while this server runs, and is private to them.`)],
        structuredContent: { project },
      };
    }
    if (tool === "view_data") return this.#viewData(input);
    if (tool === "view_change") return this.#viewChange(input);

    const known = this.#about(project);
    if (tool === "model_build" && known.changed.has(input.recipe?.name)) {
      return failed(`Not built: the user changed \`${input.recipe.name}\` themselves. ` +
        "Get their recipe with model_get, and make your changes to that.");
    }
    const result = await this.#run(tool, input);
    if (result.code || result.isError) return result;
    if (tool === "model_get") known.changed.delete(input.model);
    if (tool === "export") result.content.push(say(`The folder is ${this.#folder}`));
    if (project !== undefined && !HARMLESS.includes(tool)) {
      this.#noteBuild(known, tool === "model_set_parameters" ? input.model : input.recipe?.name, result);
      this.#page.changed(project);
    }
    if (known.changed.size) {
      const names = [...known.changed].map((name) => `\`${name}\``).join(", ");
      result.content.push(say(`Since you last read it, the user changed ${names} themselves.`));
    }
    return result;
  }

  #about(project) {
    if (!this.#known.has(project)) this.#known.set(project, { model: null, reports: new Map(), changed: new Set() });
    return this.#known.get(project);
  }

  #noteBuild(known, model, result) {
    if (!model) return;
    known.model = model;
    known.reports.set(model, JSON.parse(result.content[0].text).parts);
  }

  /** A path as the engine sees it. Throws if it is not in the folder. */
  #inside(given, name) {
    const full = path.resolve(this.#folder, given.replace(/^~(?=[\\/])/, homedir()));
    for (const folder of this.#names) {
      const steps = path.relative(folder, full);
      if (steps === "" && name === "project") throw new Error("Give the project a name, such as `desk-lamp`.");
      if (steps && !path.isAbsolute(steps) && steps.split(path.sep)[0] !== "..") return steps.split(path.sep).join("/");
    }
    throw new Error(`Only files in ${this.#folder} can be used, and \`${given}\` is not in there. ` +
      (name === "path" ? "Ask the user to copy it there, or to choose another folder in the settings." : "Give just a name."));
  }

  async #exists(project) {
    try {
      await readFile(path.join(this.#folder, project, "manifest.c3d.toml"));
      return true;
    } catch {
      return false;
    }
  }

  // The user's side -------------------------------------------------------------

  /** All that the live page needs to show a project. */
  async #load(project) {
    const scene = JSON.parse(await this.#read("scene_list", { project }));
    const known = this.#about(project);
    const model = scene.models.includes(known.model) ? known.model : scene.models[0] ?? null;
    const mine = (clip) => clip.name.startsWith(`${model}.`);
    const files = await contents(path.join(this.#folder, project));
    const about = {
      project, model,
      recipe: model === null ? null : await this.#read("model_get", { project, model }),
      // The page shows the first one.
      animations: [...scene.animations.filter(mine), ...scene.animations.filter((clip) => !mine(clip))],
      parts: known.reports.get(model) ?? [],
      // Whether the recipe alone makes the whole scene.
      alone: scene.models.length === 1 && !scene.meshes.length && !scene.images.length,
      files: files.map(({ name, data }) => ({ name, size: data.length })),
    };
    return { about, files: files.map(({ data }) => data) };
  }

  /** One part of the packed model. Without an id, of the model as it is now. */
  async #viewData({ project, id, part = 0 }) {
    try {
      if (id === undefined) {
        const known = this.#about(project);
        const text = await this.#pack(project);
        const parts = Array.from({ length: Math.ceil(text.length / PORTION) }, (_, i) => text.slice(i * PORTION, (i + 1) * PORTION));
        id = String(++this.#ids);
        this.#packed.set(id, { parts, about: await this.#aboutView(project, known) });
        for (const old of this.#packed.keys()) if (this.#packed.size > 4) this.#packed.delete(old);
      }
      const { parts, about } = this.#packed.get(id) ?? {};
      if (parts?.[part] === undefined) throw new Error("The model has changed meanwhile. Ask Claude to show it again.");
      return {
        content: [say(`Part ${part + 1} of ${parts.length} for the view.`)],
        structuredContent: { id, parts: parts.length, data: parts[part], ...(part === 0 && { about }) },
      };
    } catch (error) {
      return failed(error.message);
    }
  }

  async #pack(project) {
    // The engine writes files only. This one is gone before anyone looks at the project.
    const name = `${project}/.view.glb`;
    const file = path.join(this.#folder, name);
    try {
      await this.#read("export", { project, path: name });
      return pack(await readFile(file)).toString("base64");
    } finally {
      await rm(file, { force: true });
    }
  }

  async #aboutView(project, known) {
    const { models, animations } = JSON.parse(await this.#read("scene_list", { project }));
    const model = models.includes(known.model) ? known.model : models[0] ?? null;
    const recipe = model === null ? {} : JSON.parse(await this.#read("model_get", { project, model }));
    return {
      model,
      parameters: Object.entries(recipe.parameters ?? {}).filter(([, value]) => typeof value === "number"),
      animation: (animations.find(({ name }) => name.startsWith(`${model}.`)) ?? animations[0])?.name ?? null,
    };
  }

  async #viewChange({ project, model, parameters }) {
    const result = await this.#run("model_set_parameters", { project, model, parameters, views: ["iso"], size: 64 });
    if (result.code || result.isError) return result;
    const known = this.#about(project);
    this.#noteBuild(known, model, result);
    known.changed.add(model);
    this.#page.changed(project);
    return { content: [say("Changed.")], structuredContent: { project } };
  }

  async #buildForUser(project, recipe) {
    const result = await this.#run("model_build", { project, recipe, views: ["iso"], size: 64 });
    if (result.code || result.isError) throw new Error(result.message ?? result.content[0].text);
    const known = this.#about(project);
    this.#noteBuild(known, recipe.name, result);
    known.changed.add(recipe.name);
  }

  async #read(tool, input) {
    const result = await this.#run(tool, input);
    if (result.code || result.isError) throw new Error(result.message ?? result.content[0].text);
    return result.content[0].text;
  }

  // The engine ------------------------------------------------------------------

  /** The result of a tool, or an error of the protocol, which has a `code`. */
  async #run(name, input) {
    const call = { jsonrpc: "2.0", id: 0, method: "tools/call", params: { name, arguments: input } };
    try {
      const { result, error } = JSON.parse(await this.#ask(JSON.stringify(call)));
      return result ?? error;
    } catch (error) {
      return failed(`The modeler broke down and was started again: ${error.message}`);
    }
  }

  #ask(line) {
    if (!this.#worker) {
      const worker = this.#worker = new Worker(new URL("engine.js", import.meta.url), { workerData: { folder: this.#folder } });
      worker.on("message", (text) => {
        this.#waiting?.resolve(text);
        this.#waiting = null;
      });
      const stop = (error) => {
        if (this.#worker !== worker) return;
        this.#worker = null;
        this.#waiting?.reject(error);
        this.#waiting = null;
      };
      worker.on("error", stop);
      worker.on("exit", () => stop(new Error("it ended")));
    }
    return new Promise((resolve, reject) => {
      this.#waiting = { resolve, reject };
      this.#worker.postMessage(line);
    });
  }
}

/** The files of a project, with names relative to it. */
async function contents(folder) {
  const entries = await readdir(folder, { recursive: true, withFileTypes: true });
  return Promise.all(entries.filter((entry) => entry.isFile()).map(async (entry) => {
    const full = path.join(entry.parentPath ?? entry.path, entry.name);
    return { name: path.relative(folder, full).split(path.sep).join("/"), data: await readFile(full) };
  }));
}
