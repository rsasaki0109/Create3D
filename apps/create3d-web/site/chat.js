// The part of the page where you ask Claude. The API key stays in a variable here: it is
// not stored, since other pages on the same host could read that, and leaves this file
// only for the API client.

import { connect, Conversation } from "./ask.js";

const $ = (id) => document.getElementById(id);

/** `page` is what `Conversation` needs, plus lock(on) and restore(recipe). */
export function setUpChat(page) {
  let key = null;
  let conversation = null;
  /** Ends the wish being worked on. */
  let abort = null;
  /** Recipes from before each wish that changed the model. */
  let earlier = [];
  let used;

  /** Load what is only needed for asking. */
  let parts = null;
  const load = () => (parts ??= Promise.all([
    import("./anthropic.js").then((module) => module.default),
    fetch("recipe-reference.md").then((response) => {
      if (!response.ok) throw new Error(`The recipe format could not be loaded (${response.status})`);
      return response.text();
    }),
  ]).catch((error) => {
    parts = null;
    throw error;
  }));

  const say = (kind, words) => {
    const line = Object.assign(document.createElement("p"), { className: kind, textContent: words });
    $("log").append(line);
    $("log").scrollTop = $("log").scrollHeight;
    return line;
  };

  function showUsed() {
    const number = (value) => value.toLocaleString("en");
    $("used").textContent = used.read
      ? `${number(used.read)} tokens read (${number(used.cached)} from cache), ${number(used.written)} written` : "";
  }

  function reset() {
    abort?.abort();
    abort = null;
    conversation = null;
    earlier = [];
    used = { read: 0, cached: 0, written: 0 };
    showUsed();
    $("log").replaceChildren();
    show();
  }

  function show() {
    const busy = abort !== null;
    $("send").disabled = busy;
    $("stop").hidden = !busy;
    $("undo").hidden = busy || !earlier.length;
    $("forget").hidden = key === null;
    page.lock(busy);
  }

  function askForKey(why = "") {
    $("key-problem").textContent = why;
    $("key-form").hidden = false;
    $("key").focus();
  }

  async function ask() {
    const wish = $("wish").value.trim();
    if (!wish || abort) return;
    if (key === null) return askForKey();
    const mine = abort = new AbortController();
    const { signal } = mine;
    $("wish").value = "";
    show();
    say("wish", wish);
    const before = page.recipe();
    let changed = false, line = null, wait = say("wait", "Claude is working");
    /** Add to the line being written, or start one. */
    const write = (kind, words, id = kind) => {
      if (line?.id !== id) line = { id, element: say(kind, "") };
      line.element.textContent += words;
      $("log").append(wait);
      $("log").scrollTop = $("log").scrollHeight;
    };
    const tell = (news) => {
      if (signal.aborted && !news.changed) return;
      if (news.changed) changed = true;
      if (news.progress) write("progress", news.progress, `progress ${news.index}`);
      if (news.text) write("answer", news.text);
      if (news.step) {
        write("step", news.step, news);
        line = null;
      }
      if (news.again) {
        line?.element.remove();
        line = null;
      }
      if (news.used) {
        for (const name of Object.keys(used)) used[name] += news.used[name];
        showUsed();
        line = null;
      }
    };
    try {
      const [Anthropic, reference] = await load();
      signal.throwIfAborted();
      conversation ??= new Conversation({ page, reference });
      const end = await conversation.ask(connect(Anthropic, key), wish, signal, tell);
      if (end === "steps") say("note", "Paused after many steps. Ask to continue if something is missing.");
      if (end === "length") say("note", "The answer was cut off.");
      if (end === "refused") say("note", "A safety check of the API stopped this request.");
    } catch (error) {
      if (abort !== mine) return;
      if (signal.aborted) say("note", "Stopped");
      else {
        say("note", await explain(error));
        $("wish").value ||= wish;
        if (error.status === 401) {
          key = null;
          askForKey("The API did not accept this key.");
        }
      }
    } finally {
      wait.remove();
      if (abort === mine) {
        abort = null;
        if (changed) earlier.push(before);
        show();
      }
    }
  }

  $("ask").addEventListener("submit", (event) => {
    event.preventDefault();
    ask();
  });
  $("wish").addEventListener("keydown", (event) => {
    if (event.key === "Enter" && (event.ctrlKey || event.metaKey) && !event.isComposing) ask();
  });
  $("stop").addEventListener("click", () => abort?.abort());
  $("undo").addEventListener("click", () => {
    page.restore(earlier.pop());
    say("note", "Undone");
    show();
  });
  $("key-form").addEventListener("submit", (event) => {
    event.preventDefault();
    const given = $("key").value.trim();
    // Do not leave it in the page.
    $("key").value = "";
    if (!/^[\x21-\x7e]+$/.test(given)) return askForKey("This does not look like an API key.");
    if (given.startsWith("sk-ant-admin")) return askForKey("This key can manage your organization. Use an ordinary API key.");
    key = given;
    $("key-form").hidden = true;
    show();
    ask();
  });
  $("forget").addEventListener("click", () => {
    abort?.abort();
    key = null;
    show();
  });

  reset();
  return { reset };
}

/** What went wrong, in the API's words if it said something. */
async function explain(error) {
  const said = error.error?.error?.message;
  if (error.status === 401) return "The API did not accept the key.";
  if (error.status === 429) return `The API's limit for this key is reached: ${said ?? "try again later"}`;
  if (said) return `The API could not do this: ${said}`;
  const { APIConnectionError } = await import("./anthropic.js").catch(() => ({}));
  if (APIConnectionError && error instanceof APIConnectionError) return "The API could not be reached.";
  return error.message;
}
