// The page's connection to the MCP server on this computer (apps/create3d-mcp/node), whose
// project it shows. The address after "#live=" has the secret that the server asks for.

export class Live {
  #secret;
  /** What was loaded last. */
  version = -1;
  project = null;
  /** Whether the recipe alone makes the whole scene. */
  alone = false;

  /** The connection that the page's address asks for, or null. */
  static find(hash) {
    const secret = /^#live=([0-9a-f]{32})$/.exec(hash)?.[1];
    return secret ? new Live(secret) : null;
  }

  constructor(secret) { this.#secret = secret; }

  async #ask(action, options = {}) {
    let response;
    try {
      response = await fetch(`live/${action}`, { ...options, headers: { "x-create3d": this.#secret } });
    } catch {
      throw new Error("The connection to Create3D is lost. If Claude's app was closed, ask Claude for a new link.");
    }
    if (!response.ok) throw new Error(await response.text());
    return response;
  }

  /** Waits for something newer than what was loaded, for a while. */
  async news() { return (await this.#ask(`news?since=${this.version}`)).json(); }

  /** Get the project, with files as `Wasi` keeps them. */
  async load() {
    const bytes = new Uint8Array(await (await this.#ask("project")).arrayBuffer());
    let at = 4 + new DataView(bytes.buffer).getUint32(0, true);
    const about = JSON.parse(new TextDecoder().decode(bytes.subarray(4, at)));
    const files = new Map([["/", null], ["/project", null]]);
    for (const { name, size } of about.files) {
      const steps = name.split("/");
      for (let i = 1; i < steps.length; i++) files.set(`/project/${steps.slice(0, i).join("/")}`, null);
      files.set(`/project/${name}`, { data: bytes.slice(at, at + size), size });
      at += size;
    }
    ({ version: this.version, project: this.project, alone: this.alone } = about);
    return { about, files };
  }

  /** Build a recipe into the project. */
  async build(recipe) {
    await this.#ask("build", { method: "POST", body: JSON.stringify({ project: this.project, recipe }) });
  }
}
