// Runs conversations against a stand-in for the API, with the real client.
// node ask.mjs path/to/anthropic.js

import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import { connect, Conversation } from "../site/ask.js";

const { default: Anthropic } = await import(pathToFileURL(process.argv[2]));
const KEY = "sk-ant-test-key";

/** An answer as the API streams it. */
function stream(content, stop_reason) {
  const usage = { input_tokens: 10, cache_read_input_tokens: 5, cache_creation_input_tokens: 0, output_tokens: 1 };
  const events = [{ type: "message_start", message: { id: "msg", type: "message", role: "assistant", model: "m", content: [], stop_reason: null, stop_sequence: null, usage } }];
  for (const [index, block] of content.entries()) {
    const delta = (delta) => ({ type: "content_block_delta", index, delta });
    const [start, ...deltas] = {
      text: () => [{ ...block, text: "" }, delta({ type: "text_delta", text: block.text })],
      thinking: () => [{ type: "thinking", thinking: "", signature: "" },
        delta({ type: "thinking_delta", thinking: block.thinking }), delta({ type: "signature_delta", signature: block.signature })],
      tool_use: () => [{ ...block, input: {} },
        delta({ type: "input_json_delta", partial_json: typeof block.input === "string" ? block.input : JSON.stringify(block.input) })],
      fallback: () => [block],
    }[block.type]();
    events.push({ type: "content_block_start", index, content_block: start }, ...deltas, { type: "content_block_stop", index });
  }
  events.push({ type: "message_delta", delta: { stop_reason, stop_sequence: null }, usage: { output_tokens: 7 } }, { type: "message_stop" });
  const body = events.map((event) => `event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`).join("");
  return new Response(body, { headers: { "content-type": "text/event-stream" } });
}

const say = (text) => ({ type: "text", text });
const think = (thinking) => ({ type: "thinking", thinking, signature: "signed" });
let calls = 0;
const use = (name, input) => ({ type: "tool_use", id: `call_${calls++}`, name, input });

/** A conversation whose API gives `answers`, in order. */
function setUp(...answers) {
  const all = { requests: [], news: [], built: [], recipe: '{"size": 1}' };
  const page = {
    recipe: () => all.recipe,
    picture: async () => "UElD",
    look: async (views) => `VIEWS${views.length}`,
    checkMotion: async () => ({ colliding_pairs: 1, depth: 0.123456789 }),
    build: async (recipe) => {
      all.built.push(recipe);
      if (recipe.includes("bad")) throw new Error("bad is unknown");
      all.recipe = recipe;
      return { parts: [{ name: "a" }], animations: [] };
    },
  };
  const client = connect(Anthropic, KEY, {
    maxRetries: 0,
    fetch: async (url, { headers, body, signal }) => {
      signal?.throwIfAborted();
      assert.equal(new URL(url).origin, "https://api.anthropic.com");
      assert.equal(new Headers(headers).get("authorization"), `Bearer ${KEY}`);
      assert.ok(!body.includes(KEY));
      all.requests.push(JSON.parse(body));
      const answer = answers.shift();
      assert.ok(answer, "one request too many");
      return typeof answer === "function" ? answer() : answer;
    },
  });
  const conversation = new Conversation({ page, reference: "REFERENCE" });
  all.ask = (wish, signal = new AbortController().signal) =>
    conversation.ask(client, wish, signal, (news) => all.news.push(news));
  return all;
}
const results = (request) => request.messages.at(-1).content;

// A change, a mistake that is corrected from where it was, and a second wish.
{
  const t = setUp(
    stream([think("I will make it larger."), use("edit_recipe", { edits: [{ old_text: "1", new_text: "bad" }] })], "tool_use"),
    stream([use("edit_recipe", { edits: [{ old_text: "nowhere", new_text: "" }] }), use("edit_recipe", { edits: [{ old_text: "bad", new_text: "2" }] })], "tool_use"),
    stream([use("look", { views: [{ azimuth: 0, elevation: 0 }] }), use("check_motion", { animation: true })], "tool_use"),
    stream([say("It is larger.")], "end_turn"),
    stream([say("Two.")], "end_turn"),
    stream([say("Three.")], "end_turn"),
  );
  assert.equal(await t.ask("Larger"), "done");
  assert.deepEqual(t.built, ['{"size": bad}', '{"size": 2}']);
  const [first, second, third, fourth] = t.requests;
  assert.match(first.system[0].text, /REFERENCE$/);
  assert.match(first.messages[0].content[0].text, /"size": 1/);
  assert.equal(results(second)[0].is_error, true);
  assert.match(results(second)[0].content, /bad is unknown/);
  assert.equal(results(third)[0].is_error, true);
  assert.match(results(third)[0].content, /not in the recipe/);
  assert.equal(results(third)[1].content.at(-1).source.data, "VIEWS4");
  assert.equal(results(fourth)[0].content[0].source.data, "VIEWS1");
  assert.match(results(fourth)[1].content, /0\.12346\b/);
  assert.ok(t.news.some((news) => news.progress === "I will make it larger."));
  assert.ok(t.news.some((news) => news.used?.read === 15 && news.used.cached === 5));

  // The recipe is only sent again if someone else changed it.
  await t.ask("What size?");
  assert.equal(t.requests[4].messages.at(-1).content.some((b) => b.text?.includes("<recipe>")), false);
  t.recipe = '{"size": 3}';
  await t.ask("And now?");
  assert.match(t.requests[5].messages.at(-1).content[0].text, /"size": 3/);

  // The API refuses a history that was edited.
  for (let i = 1; i < t.requests.length; i++) {
    const [before, after] = [t.requests[i - 1], t.requests[i]];
    assert.deepEqual(after.messages.slice(0, before.messages.length), before.messages);
    assert.deepEqual([after.system, after.tools], [before.system, before.tools]);
  }
}

// Text that occurs twice, and input that does not fit the description.
{
  const t = setUp(
    stream([use("edit_recipe", { edits: [{ old_text: '"', new_text: "" }] }), use("write_recipe", { text: "x" }), use("look", { views: [] }), use("fly", {})], "tool_use"),
    stream([say("Sorry.")], "end_turn"),
  );
  await t.ask("Go");
  assert.deepEqual(t.built, []);
  const said = results(t.requests[1]).map((result) => (assert.ok(result.is_error), result.content));
  [/more than once/, /recipe is missing/, /empty/, /no tool/].forEach((pattern, i) => assert.match(said[i], pattern));
}

// Whatever is broken off leaves no trace in the next wish.
for (const [broken, expected] of [
  [stream([say("I cannot"), use("write_recipe", { recipe: "{}" })], "refusal"), "refused"],
  [stream([use("write_recipe", { recipe: "{}" })], "max_tokens"), /cut off/],
  [new Response('{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}', { status: 401, headers: { "content-type": "application/json" } }), { status: 401 }],
]) {
  const t = setUp(broken, stream([say("Yes.")], "end_turn"));
  if (typeof expected === "string") assert.equal(await t.ask("First"), expected);
  else await assert.rejects(t.ask("First"), expected);
  assert.deepEqual(t.built, []);
  await t.ask("Second");
  assert.equal(t.requests[1].messages.length, 1);
  assert.match(t.requests[1].messages[0].content[0].text, /<recipe>/);
}

// Stopping between steps.
{
  const stop = new AbortController();
  const t = setUp(() => (stop.abort(), stream([use("write_recipe", { recipe: "{}" })], "tool_use")));
  await assert.rejects(t.ask("Go", stop.signal), { name: "AbortError" });
  assert.deepEqual(t.built, []);
}

// A damaged tool input is asked for again.
{
  const t = setUp(stream([use("write_recipe", '{"recipe": x}')], "tool_use"), stream([say("Done.")], "end_turn"));
  assert.equal(await t.ask("Go"), "done");
  assert.ok(t.news.some((news) => news.again));
}

// After another model took over, calls of the first one are neither run nor sent back.
{
  const fallback = { type: "fallback", from: { model: "a" }, to: { model: "b" } };
  const t = setUp(
    stream([think("x"), say("Let me"), use("write_recipe", { recipe: "first" }), fallback, use("write_recipe", { recipe: "second" })], "tool_use"),
    stream([say("Done.")], "end_turn"),
  );
  await t.ask("Go");
  assert.deepEqual(t.built, ["second"]);
  assert.deepEqual(t.requests[1].messages[1].content.map((block) => block.type), ["text", "fallback", "tool_use"]);
}

// A model that never finishes is stopped.
{
  const t = setUp(...Array.from({ length: 16 }, () => stream([use("look", { views: [{ azimuth: 0, elevation: 0 }] })], "tool_use")));
  assert.equal(await t.ask("Go"), "steps");
}
console.log("ok");
