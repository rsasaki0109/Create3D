// Serves the live page: the web page from apps/create3d-web, which follows one project.
// It can be reached from this computer only, and changes nothing without the secret in
// its address, so other pages in the browser cannot use it.

import { randomBytes, timingSafeEqual } from "node:crypto";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";

const TYPES = {
  html: "text/html; charset=utf-8", js: "text/javascript; charset=utf-8", css: "text/css; charset=utf-8",
  wasm: "application/wasm",
};
const FILE = /^\/([a-z0-9-]+\.(html|js|css|wasm))$/;
/** A request for news is answered after this long even if there are none. */
const PATIENCE = 25_000;
const MAX_RECIPE = 5_000_000;

export class LivePage {
  #project; #address = null;
  #secret = randomBytes(16).toString("hex");
  /** What is shown, and how often that changed. */
  #news = { version: 0, project: null };
  #listeners = new Set();

  /** `project` has load(name) and build(name, recipe). */
  constructor(project) { this.#project = project; }

  /** Show a project. Returns the address of the page. */
  async show(project) {
    if (this.#news.project !== project) this.changed(project);
    this.#address ??= new Promise((resolve, reject) => {
      const server = createServer((request, response) => {
        this.#serve(request, response, server.address().port).catch((error) => {
          if (!response.headersSent) send(response, 400, error.message);
        });
      });
      server.on("error", reject);
      server.listen(0, "127.0.0.1", () => resolve(`http://127.0.0.1:${server.address().port}/#live=${this.#secret}`));
    });
    return this.#address;
  }

  /** Tell open pages that a project is different now. */
  changed(project) {
    this.#news = { version: this.#news.version + 1, project };
    for (const listener of [...this.#listeners]) listener();
  }

  async #serve(request, response, port) {
    // Another site's name could be made to point here.
    if (request.headers.host !== `127.0.0.1:${port}`) return send(response, 403, "wrong host");
    const { pathname, searchParams } = new URL(request.url, "http://127.0.0.1");
    if (!pathname.startsWith("/live/")) {
      const [, name, type] = FILE.exec(pathname === "/" ? "/index.html" : pathname) ?? [];
      const data = name && await readFile(new URL(`page/${name}`, import.meta.url)).catch(() => null);
      return data ? send(response, 200, data, TYPES[type]) : send(response, 404, "not found");
    }

    const secret = Buffer.from(request.headers["x-create3d"] ?? "");
    const right = Buffer.from(this.#secret);
    if (secret.length !== right.length || !timingSafeEqual(secret, right)) return send(response, 403, "wrong address");
    const action = `${request.method} ${pathname.slice(6)}`;
    if (action === "GET news") {
      if (Number(searchParams.get("since")) === this.#news.version) await this.#nextNews(response);
      return send(response, 200, JSON.stringify(this.#news), "application/json");
    }
    if (action === "GET project") {
      const { version, project } = this.#news;
      const { about, files } = await this.#project.load(project);
      const head = Buffer.from(JSON.stringify({ ...about, version }));
      const length = Buffer.alloc(4);
      length.writeUInt32LE(head.length);
      return send(response, 200, Buffer.concat([length, head, ...files]), "application/octet-stream");
    }
    if (action === "POST build") {
      const { project, recipe } = JSON.parse(await body(request));
      // The page may be behind if Claude has just turned to another project.
      if (project !== this.#news.project) throw new Error("Claude has opened another project.");
      await this.#project.build(project, recipe);
      this.changed(project);
      return send(response, 200, "{}", "application/json");
    }
    return send(response, 404, "not found");
  }

  #nextNews(response) {
    return new Promise((resolve) => {
      const done = () => {
        clearTimeout(timer);
        this.#listeners.delete(done);
        resolve();
      };
      const timer = setTimeout(done, PATIENCE);
      this.#listeners.add(done);
      response.on("close", done);
    });
  }
}

function send(response, status, data, type = "text/plain; charset=utf-8") {
  response.writeHead(status, { "content-type": type, "cache-control": "no-store", "x-content-type-options": "nosniff", "x-frame-options": "DENY" });
  response.end(data);
}

async function body(request) {
  const chunks = [];
  let size = 0;
  for await (const chunk of request) {
    size += chunk.length;
    if (size > MAX_RECIPE) throw new Error("The recipe is too large.");
    chunks.push(chunk);
  }
  return Buffer.concat(chunks).toString();
}
