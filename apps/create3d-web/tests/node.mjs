// Runs the WebAssembly module as the page does, without a browser.
// node node.mjs create3d.wasm samples/recipes

import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { Create3D } from "../site/create3d.js";
import { pack, unpack } from "../site/link.js";

const [wasm, recipes] = process.argv.slice(2);
const module = await WebAssembly.compile(readFileSync(wasm));
const builder = await Create3D.load(module);
const helper = await Create3D.load(module);
const timed = (what, run) => {
  const start = performance.now();
  const result = run();
  times.push(`${what} ${Math.round(performance.now() - start)} ms`);
  return result;
};
let times;
for (const file of readdirSync(recipes)) {
  times = [];
  const recipe = JSON.parse(readFileSync(`${recipes}/${file}`));
  const { answer: { missing } } = builder.call({ do: "plan", recipe });
  timed("mesh", () => {
    for (const part of missing.slice(0, 2)) {
      builder.call({ do: "keep" }, helper.call({ do: "mesh", recipe, part }).output);
    }
  });
  assert.equal(builder.call({ do: "plan", recipe }).answer.missing.length, Math.max(0, missing.length - 2));
  const { answer } = timed("build", () => builder.call({ do: "build", recipe }));
  assert.ok(answer.parts.length > 0);
  helper.files = structuredClone(builder.files);
  const animation = answer.animations[0]?.name ?? null;
  const size = 512;
  const shot = { azimuth: 35, elevation: 28, time: 0.5, size };
  for (const c3d of [builder, helper]) c3d.call({ do: "open", animation });
  const draft = timed("draft", () => builder.call({ do: "draft", shot })).output;
  assert.equal(draft.length, size * size * 4);
  for (const c3d of [builder, helper]) c3d.call({ do: "stage", shot, floor: true });
  const light = [
    timed("sample", () => builder.call({ do: "expose", from: 0, to: 1 })),
    helper.call({ do: "expose", from: 1, to: 2 }),
  ];
  for (const { output } of light) timed("add", () => builder.call({ do: "add" }, output));
  const quick = timed("preview", () => builder.call({ do: "develop", quick: true })).output;
  const picture = timed("develop", () => builder.call({ do: "develop" })).output;
  assert.equal(picture.length, draft.length);
  assert.equal(quick.length, picture.length);
  assert.notDeepEqual(quick, picture);
  const glb = builder.call({ do: "export", format: "glb" }).output;
  assert.equal(new TextDecoder().decode(glb.subarray(0, 4)), "glTF");
  const usda = builder.call({ do: "export", format: "usda" }).output;
  assert.equal(new TextDecoder().decode(usda.subarray(0, 5)), "#usda");
  console.log(`${file}: ${times.join(", ")}, GLB ${glb.length} bytes`);
}
assert.throws(() => builder.call({ do: "build", recipe: { name: "x", parts: [] } }));

// Links bring back exactly what was shared, and damaged ones are refused.
for (const file of readdirSync(recipes)) {
  const shared = { recipe: readFileSync(`${recipes}/${file}`, "utf8") + "日本語", azimuth: -12.5, elevation: 30, time: 0.25 };
  const hash = await pack(shared);
  assert.match(hash, /^#m=[\w-]+$/);
  assert.deepEqual(await unpack(hash), shared);
  await assert.rejects(unpack(hash.slice(0, hash.length / 2)), /cut off/);
}
assert.equal(await unpack(""), null);
await assert.rejects(unpack("#m=%%%"), /cut off/);
const huge = await pack({ recipe: " ".repeat(5_000_000), azimuth: 0, elevation: 0, time: 0 });
await assert.rejects(unpack(huge), /cannot be read/);
console.log("ok");
