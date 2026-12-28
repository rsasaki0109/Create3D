// What stands between the MCP client and the modeler: keeps all files in one folder, and
// brings together what Claude does and what the user does on the live page.

import { readFile, readdir, realpath, mkdir } from "node:fs/promises";
import { homedir } from "node:os";
import path from "node:path";
import { Worker } from "node:worker_threads";
import { LivePage } from "./page.js";

const LIVE_VIEW = {
  name: "live_view",
  description: "Get the address of a page on the user's own computer that shows the project and follows " +
    "every change. There they can turn the model, play its animation, move sliders for its parameters, " +
    "edit the recipe, and save files.",
  inputSchema: {
    type: "object", required: ["project"], additionalProperties: false,
    properties: { project: { type: "string", description: "Project name" } },
  },
  annotations: { readOnlyHint: true, openWorldHint: false },
};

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
      const text = await this.#ask(line);
      if (!text) return "";
      const reply = JSON.parse(text);
      if (message?.method === "initialize") {
        reply.result.instructions += ` Here, projects are folders in ${this.#folder}: give a short name such as ` +
          "`desk-lamp` as `project`. Files to import must be in that folder, and exports are written there; give their " +
          "names as `path`. After the first build, call `live_view` and give the user the link. They can change " +
          "the recipe there, so get the current one with `model_get` before you build on it again.";
      }
      if (message?.method === "tools/list") {
        for (const { inputSchema: { properties } } of reply.result.tools) {
          if (properties.project) properties.project.description = "Project name";
        }
        reply.result.tools.push(LIVE_VIEW);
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
      return { content: [say(`${address}\nGive the user this link. It works on this computer while this server runs, and is private to them.`)] };
    }

    const known = this.#about(project);
    if (tool === "model_build" && known.changed.has(input.recipe?.name)) {
      return failed(`Not built: the user changed \`${input.recipe.name}\` on the live page. ` +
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
      result.content.push(say(`Since you last read it, the user changed ${names} on the live page.`));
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
