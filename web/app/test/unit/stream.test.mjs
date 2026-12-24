// The service worker with a page made of a few lines.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const parts = [10, 10, 5].map((n, i) => new Uint8Array(n).map((_, k) => i * 10 + k));
const text = readFileSync(new URL("../../public/sw.js", import.meta.url), "utf8");

function worker(plan) {
  const on = {};
  const asked = [];
  const page = {
    postMessage(m, [port]) {
      asked.push(m.t === "part" ? m.index : m.t);
      const answer = m.t === "stream" ? (m.token === "good" ? plan : { error: "unknown" }) : m.t === "part" ? { bytes: parts[m.index] } : {};
      port.postMessage(answer);
      setTimeout(() => port.close(), 200);
    },
  };
  const self = {
    addEventListener: (t, f) => (on[t] = f), skipWaiting() {},
    location: { origin: "https://drive.test" }, clients: { matchAll: async () => [page], claim: async () => {} },
  };
  const near = (f, ms) => setTimeout(f, ms).unref();
  vm.runInNewContext(text, { self, URL, Response, ReadableStream, MessageChannel, setTimeout: near, clearTimeout, Promise, Error, Number, Math, String });
  const get = async (path, headers = {}) => {
    let answer = null;
    on.fetch({ request: { url: `https://drive.test${path}`, headers: new Headers(headers) }, respondWith: (r) => (answer = r) });
    return answer && (await answer);
  };
  return { get, asked };
}
const PLAN = { size: 25, segments: [10, 10, 5], contentType: "video/mp4" };

test("a range reads only the parts that it touches", async () => {
  const w = worker(PLAN);
  const r = await w.get("/_stream/good/a.mp4", { range: "bytes=12-21" });
  assert.equal(r.status, 206);
  assert.equal(r.headers.get("content-range"), "bytes 12-21/25");
  assert.deepEqual([...new Uint8Array(await r.arrayBuffer())], [12, 13, 14, 15, 16, 17, 18, 19, 20, 21]);
  assert.deepEqual(w.asked, ["stream", 1, 2]);
});

test("a range behind the end, an unknown stream and other requests", async () => {
  const w = worker(PLAN);
  assert.equal((await w.get("/_stream/good", { range: "bytes=25-" })).status, 416);
  assert.equal((await w.get("/_stream/other")).status, 404);
  assert.equal(await w.get("/index.html"), null);
});

test("a download is whole, carries its name safely and asks for the check at its end", async () => {
  const w = worker({ ...PLAN, download: true, name: "a'b\"\n.mp4" });
  const r = await w.get("/_stream/good");
  assert.equal((await r.arrayBuffer()).byteLength, 25);
  assert.equal(r.headers.get("content-disposition"), "attachment; filename*=UTF-8''a%27b%22%0A.mp4");
  assert.match(r.headers.get("content-security-policy"), /sandbox/);
  assert.equal(w.asked.at(-1), "end");
});
