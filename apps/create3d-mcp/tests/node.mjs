// Drives the packed server the way an MCP client and the live page do.
// node node.mjs target/mcp/package samples/recipes

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";

const [server, recipes] = process.argv.slice(2);
const top = realpathSync(mkdtempSync(path.join(tmpdir(), "create3d ")));
const folder = path.join(top, "new", "Projekte 3D");
const child = spawn(process.execPath, [path.join(server, "index.js"), folder], { stdio: ["pipe", "pipe", "inherit"] });
const waiting = new Map();
createInterface({ input: child.stdout }).on("line", (line) => {
  const reply = JSON.parse(line);
  waiting.get(reply.id)(reply);
  waiting.delete(reply.id);
});
let ids = 0;
const ask = (method, params) => new Promise((resolve) => {
  waiting.set(++ids, resolve);
  child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: ids, method, params }) + "\n");
});
const call = async (name, input) => {
  const { result } = await ask("tools/call", { name, arguments: input });
  const words = result.content.filter((c) => c.type === "text").map((c) => c.text).join("\n");
  return { failed: result.isError === true, words, content: result.content };
};
const works = async (name, input) => {
  const answer = await call(name, input);
  assert.ok(!answer.failed, answer.words);
  return answer;
};
const fails = async (name, input, why) => {
  const answer = await call(name, input);
  assert.ok(answer.failed);
  assert.match(answer.words, why);
};

try {
  const { result: hello } = await ask("initialize", { protocolVersion: "2025-06-18", capabilities: {} });
  assert.equal(hello.serverInfo.name, "create3d");
  assert.ok(hello.instructions.includes(folder));
  child.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n');
  const { result: { tools } } = await ask("tools/list");
  assert.ok(["model_build", "live_view"].every((name) => tools.some((tool) => tool.name === name)));
  assert.equal((await ask("nonsense")).error.code, -32601);
  assert.equal((await ask("tools/call", { name: "nonsense" })).error.code, -32602);

  // Every sample builds, with a picture small enough for clients.
  for (const file of readdirSync(recipes)) {
    const start = performance.now();
    const recipe = JSON.parse(readFileSync(path.join(recipes, file)));
    const { content } = await works("model_build", { project: path.parse(file).name, recipe });
    const picture = content.find((c) => c.type === "image");
    assert.ok(picture.data.length < 900_000, `${file}: the picture is too large`);
    console.log(`${file}: ${Math.round(performance.now() - start)} ms, picture ${picture.data.length} characters`);
  }

  // Files are used in the folder only, whichever way they are named.
  const box = (size) => ({ name: "box", parameters: { size }, parts: [{ name: "body", shape: { op: "box", size: ["=size", 1, 1] } }] });
  await works("model_build", { project: path.join(folder, "crate"), recipe: box(1) });
  const wrote = await works("export", { project: "crate", path: "crate.glb" });
  assert.ok(wrote.words.includes(folder));
  assert.equal(readFileSync(path.join(folder, "crate.glb")).toString("latin1", 0, 4), "glTF");
  writeFileSync(path.join(top, "secret.glb"), "secret");
  for (const outside of ["../../secret.glb", path.join(top, "secret.glb"), "crate/../../../secret.glb"]) {
    await fails("mesh_import", { project: "crate", name: "s", path: outside }, /Only files in/);
    await fails("export", { project: "crate", path: outside }, /Only files in/);
  }
  if (process.platform !== "win32") {
    symlinkSync(top, path.join(folder, "link"));
    symlinkSync(path.join(top, "missing.glb"), path.join(folder, "dangling.glb"));
    assert.ok((await call("import_gltf", { project: "crate", path: "link/secret.glb" })).failed);
    for (const link of ["link/secret.glb", "link/new.glb", "dangling.glb"]) {
      assert.ok((await call("export", { project: "crate", path: link })).failed, link);
    }
    assert.ok(!existsSync(path.join(top, "new.glb")) && !existsSync(path.join(top, "missing.glb")));
  }
  assert.equal(readFileSync(path.join(top, "secret.glb"), "utf8"), "secret");
  await fails("model_build", { project: "../elsewhere", recipe: box(1) }, /Only files in/);
  await fails("model_build", { project: ".", recipe: box(1) }, /name/);
  assert.ok(!existsSync(path.join(folder, "..", "elsewhere")));
  await works("mesh_import", { project: "mesh", name: "crate", path: "crate.glb" });

  // The live page shows what Claude builds.
  await fails("live_view", { project: "nothing" }, /build something/);
  const address = new URL((await works("live_view", { project: "crate" })).words.split("\n")[0]);
  assert.equal(address.hostname, "127.0.0.1");
  const secret = address.hash.slice("#live=".length);
  const page = (action, options = {}) => fetch(new URL(action, address), { headers: { "x-create3d": secret }, ...options });
  assert.equal((await fetch(address)).headers.get("content-type"), "text/html; charset=utf-8");
  for (const file of ["app.js", "live.js", "create3d.wasm"]) assert.equal((await page(file)).status, 200);
  for (const file of ["../index.js", "%2e%2e/index.js", "manifest.json"]) assert.equal((await page(file)).status, 404);
  for (const headers of [{}, { "x-create3d": "0".repeat(32) }]) {
    assert.equal((await page("live/project", { headers })).status, 403);
  }
  const load = async () => {
    const bytes = Buffer.from(await (await page("live/project")).arrayBuffer());
    return JSON.parse(bytes.subarray(4, 4 + bytes.readUInt32LE(0)));
  };
  const shown = await load();
  assert.deepEqual([shown.project, shown.model, shown.alone], ["crate", "box", true]);
  assert.equal(shown.parts[0].name, "body");
  assert.ok(shown.files.some((file) => file.name === "manifest.c3d.toml"));
  const news = page(`live/news?since=${shown.version}`).then((response) => response.json());
  await works("model_set_parameters", { project: "crate", model: "box", parameters: { size: 2 } });
  assert.ok((await news).version > shown.version);
  assert.equal(JSON.parse((await load()).recipe).parameters.size, 2);

  // Claude cannot overwrite unseen changes that the user made there.
  const build = (project, recipe) => page("live/build", { method: "POST", body: JSON.stringify({ project, recipe }) });
  assert.equal((await build("crate", box(3))).status, 200);
  assert.equal((await build("crate", { name: "box", parts: [] })).status, 400);
  assert.equal((await build("radio", box(3))).status, 400);
  await fails("model_build", { project: "crate", recipe: box(4) }, /the user changed `box`/);
  assert.match((await works("render", { project: "crate" })).words, /the user changed `box`/);
  const theirs = await works("model_get", { project: "crate", model: "box" });
  assert.equal(JSON.parse(theirs.content[0].text).parameters.size, 3);
  await works("model_build", { project: "crate", recipe: box(4) });

  // What was asked is still answered when the client hangs up.
  const last = works("render", { project: "crate" });
  child.stdin.end();
  await last;
  assert.equal(await new Promise((resolve) => child.on("exit", resolve)), 0);
  console.log("ok");
} finally {
  child.kill();
  rmSync(top, { recursive: true });
}
