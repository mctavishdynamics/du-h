// The queue of uploads on its own, with a core and a service made of a few
// lines: what runs, waits, pauses and ends.

import assert from "node:assert/strict";
import { test } from "node:test";

const PART = 4;
let copies = 0;

/** A queue of its own. `on.send` decides about each request that moves data. */
async function queue(on = {}) {
  const q = await import(`../../src/core/queue.ts?${++copies}`);
  const seen = new Map();
  const calls = [];
  const sent = [];
  let made = 0;
  const core = {
    call(req) {
      calls.push(req);
      const own = on[req.op]?.(req);
      if (own !== undefined) return own;
      if (req.op === "uploadStart") return { upload: `up-${++made}`, segmentBytes: PART };
      if (req.op === "uploadSign") return { url: `${req.upload}/${req.index}` };
      if (req.op === "uploadFinishMany") return { uploads: req.uploads.map((u) => ({ ok: { id: `item-${u.upload}`, version: "v", media: null } })) };
      return {};
    },
    callWith(req, input) {
      calls.push(req);
      if (req.op === "uploadSeal") return { ok: { url: `${req.upload}/${req.index}` }, data: input };
      if (req.op === "uploadResume") return { ok: JSON.parse(new TextDecoder().decode(input)), data: new Uint8Array() };
      return { ok: {}, data: new Uint8Array([1]) };
    },
  };
  q.begin({
    core,
    post: (m) => m.t === "job" && seen.set(m.job.id, m.job),
    exchange: async (s, body, signal) => {
      await on.send?.(s, signal);
      sent.push(s.url);
      return new TextEncoder().encode("{}");
    },
    previews: async () => {},
  });
  const add = (id, size, saved, more) =>
    void q.add({
      job: { id, name: `${id}.bin`, folder: "f", state: "queued", reason: "", size, done: 0, retried: 0, retries: 0, speed: 0 },
      file: new File([new Uint8Array(size)], `${id}.bin`), folder: "f", collision: "ask", saved, ...more,
    });
  const state = (id) => seen.get(id)?.state;
  const until = async (id, ...states) => {
    for (const end = Date.now() + 5000; Date.now() < end; await new Promise((r) => setTimeout(r, 5))) if (states.includes(state(id))) return seen.get(id);
    assert.fail(`${id} is ${state(id)}, not ${states}`);
  };
  return { q, add, state, until, calls, sent, seen };
}
/** Holds each request until its signal or `open`. */
function gate() {
  let open;
  const free = new Promise((r) => (open = r));
  const send = (_, signal) =>
    Promise.race([free, new Promise((_, no) => signal.addEventListener("abort", () => no(new DOMException("aborted", "AbortError"))))]);
  return { send, open };
}

test("each file ends in the vault, small ones in one revision", async () => {
  const t = await queue();
  for (let i = 0; i < 6; i++) t.add(`a${i}`, 10);
  for (let i = 0; i < 6; i++) await t.until(`a${i}`, "complete");
  assert.equal(t.sent.length, 18);
  assert.ok(t.calls.filter((c) => c.op === "uploadFinishMany").length < 6);
});

test("paused uploads give their places to the ones that wait", async () => {
  const held = gate();
  let hold = true;
  const t = await queue({ send: (s, signal) => (hold ? held.send(s, signal) : undefined) });
  for (const id of ["a", "b", "c", "later"]) t.add(id, 40);
  for (const id of ["a", "b", "c"]) await t.until(id, "transferring", "preparing");
  assert.equal(t.state("later"), "queued");
  hold = false;
  for (const id of ["a", "b", "c"]) t.q.steer({ t: "pause", job: id });
  await t.until("later", "complete");
  for (const id of ["a", "b", "c"]) assert.equal(t.state(id), "paused");
  // They go on where they were, and no part is sealed twice.
  for (const id of ["a", "b", "c"]) t.q.steer({ t: "resume", job: id });
  for (const id of ["a", "b", "c"]) await t.until(id, "complete");
  const sealed = t.calls.filter((c) => c.op === "uploadSeal").map((c) => `${c.upload}/${c.index}`);
  assert.equal(new Set(sealed).size, sealed.length);
  assert.equal(new Set(t.sent).size, 40);
});

test("a canceled upload publishes nothing and frees its place", async () => {
  const held = gate();
  const t = await queue({ send: held.send });
  t.add("a", 40);
  await t.until("a", "transferring");
  t.q.steer({ t: "cancel", job: "a" });
  await t.until("a", "canceled");
  held.open();
  t.add("b", 8);
  await t.until("b", "complete");
  assert.equal(t.calls.filter((c) => c.op === "uploadCancel").length, 1);
  assert.equal(t.calls.filter((c) => c.op === "uploadFinishMany").flatMap((c) => c.uploads).length, 1);
});

test("a service that is away for a moment ends no upload", async () => {
  let away = 2;
  const t = await queue({ send: () => { if (away-- > 0) throw new TypeError("the connection failed"); } });
  t.add("a", 4);
  const end = await t.until("a", "complete");
  assert.equal(end.retries, 2);
});

test("a name that exists asks, and the answer goes on without sending again", async () => {
  const t = await queue({
    uploadFinishMany: ({ uploads: [u] }) => (u.collision === "ask" ? { uploads: [{ error: "name collision: a exists" }] } : undefined),
  });
  t.add("a", 8);
  await t.until("a", "blocked");
  t.q.steer({ t: "resume", job: "a", collision: "keepBoth" });
  await t.until("a", "complete");
  assert.equal(t.sent.length, 2);
});

test("what the owner saw at the destination goes along until the owner chooses again", async () => {
  const t = await queue({
    uploadFinishMany: ({ uploads: [u] }) => (u.expects === "old" ? { uploads: [{ error: "name collision: a has another version now" }] } : undefined),
  });
  t.add("a", 8, undefined, { collision: "newVersion", seen: { expects: "old", alike: ["A"] } });
  await t.until("a", "blocked");
  const last = () => t.calls.filter((c) => c.op === "uploadFinishMany").at(-1).uploads[0];
  assert.deepEqual([last().expects, last().alike], ["old", ["A"]]);
  t.q.steer({ t: "resume", job: "a", collision: "newVersion" });
  await t.until("a", "complete");
  assert.equal(last().expects, undefined);
  assert.equal(t.sent.length, 2);
});

test("an upload whose folder is gone takes another one and sends nothing again", async () => {
  const t = await queue({
    uploadFinishMany: ({ uploads: [u] }) => (u.folder === "f" ? { uploads: [{ error: "missing destination: the folder is in the trash; choose another folder" }] } : undefined),
  });
  t.add("a", 8);
  const stopped = await t.until("a", "blocked");
  assert.match(stopped.reason, /folder is no longer there/);
  t.q.steer({ t: "resume", job: "a", folder: "g" });
  assert.equal((await t.until("a", "complete")).folder, "g");
  assert.equal(t.sent.length, 2);
});

test("a saved upload sends only what has no receipt", async () => {
  const t = await queue();
  const saved = new TextEncoder().encode(JSON.stringify({ upload: "old", size: 12, segmentBytes: PART, confirmed: [true, true, false] }));
  t.add("a", 12, saved);
  await t.until("a", "complete");
  assert.deepEqual(t.sent, ["old/2"]);
});
