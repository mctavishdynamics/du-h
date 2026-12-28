// The core worker: it holds the client core (WebAssembly) with the keys of
// an unlocked device, off the main thread. Control requests block here;
// segments move with fetch beside them, so browsing goes on during a
// transfer. Locking ends the worker and its memory with it.

import wasmUrl from "../../../drive_web.wasm?url";
import { DriveError, load, type Module } from "../../../drive.mjs";
import { away, pause, Refused, Silent, transient, type Signed } from "./fault.ts";
import * as web from "./fetches.ts";
import * as uploads from "./queue.ts";
import type { ContentCoverage, Copy, FromWorker, IndexState, ToWorker } from "./types";

declare const self: DedicatedWorkerGlobalScope;

const post = (m: FromWorker, transfer: Transferable[] = []) => self.postMessage(m, transfer);

/** How long the service may be silent. After a silence the next requests
 *  wait less, and the retries of the core that follow at once do not wait
 *  again, so that the page is free soon. */
const PATIENCE = 30_000;
let silentAt = -Infinity;

/** One blocking request: only a dedicated worker may send one. */
function http(
  head: { method: string; url: string; headers: Record<string, string> },
  body: Uint8Array,
  limit: number,
) {
  if (performance.now() - silentAt < 2000) throw new Error("no answer from the service");
  const x = new XMLHttpRequest();
  x.open(head.method, head.url, false);
  x.responseType = "arraybuffer";
  x.timeout = silentAt > 0 ? PATIENCE / 3 : PATIENCE;
  for (const [k, v] of Object.entries(head.headers)) x.setRequestHeader(k, v);
  const before = performance.now();
  post({ t: "asked", open: 1 });
  try {
    x.send(head.method === "GET" ? null : (body as Uint8Array<ArrayBuffer>));
  } catch {
    // A refused connection may be back at the next try; silence is not.
    if (performance.now() - before > 5000) silentAt = performance.now();
    throw new Error("no answer from the service");
  } finally {
    post({ t: "asked", open: -1 });
  }
  if (x.status === 0) throw new Error("no answer from the service");
  silentAt = -Infinity;
  const answer = new Uint8Array(x.response ?? new ArrayBuffer(0));
  if (answer.length > limit) throw new Error("the answer is larger than its limit");
  return { status: x.status, body: answer };
}

const pauseCell =
  typeof SharedArrayBuffer === "function" ? new Int32Array(new SharedArrayBuffer(4)) : null;
function sleep(ms: number) {
  if (pauseCell) Atomics.wait(pauseCell, 0, 0, ms);
  else for (const end = performance.now() + ms; performance.now() < end; );
}

let core: Module;
const loading = (async () => {
  const wasm = await (await fetch(wasmUrl)).arrayBuffer();
  core = await load(wasm, { http, sleep });
  uploads.begin({ core, post, exchange, previews });
  web.begin({ core, exchange, saved: (t) => (post({ t: "fetched", name: t.name, files: t.files, node: t.node, folder: t.folder }), post({ t: "changed" })) });
})();

// -- small tools -----------------------------------------------------------------

/** What the storage holds is not what was stored. */
class Damaged extends Error {
  kind = "integrity";
}

/** The longest silence during a request that moves data. */
const SILENCE = 60_000;

/** One request beside the core. Data may take as long as it moves; only
 *  silence ends the request. */
async function exchange(...a: Parameters<typeof ask>) {
  return (await ask(...a)).bytes;
}

/** The same, with the status of a good answer. */
async function ask(s: Signed, body: Uint8Array | null, signal?: AbortSignal, silence = SILENCE) {
  const { status, bytes } = body ? await send(s, body, signal, silence) : await receive(s, signal, silence);
  if (status < 200 || status > 299) {
    let p: { code?: string; title?: string } = {};
    try {
      p = JSON.parse(new TextDecoder().decode(bytes));
    } catch {
      // Something in between answered, not the service.
    }
    throw new Refused(status, p.code ?? "http", p.title ?? `status ${status}`);
  }
  return { status, bytes };
}

async function receive(s: Signed, signal: AbortSignal | undefined, silence: number) {
  const c = new AbortController();
  const stop = () => c.abort();
  if (signal?.aborted) stop();
  signal?.addEventListener("abort", stop);
  let silent = false;
  let timer = 0;
  const heard = () => {
    clearTimeout(timer);
    timer = self.setTimeout(() => ((silent = true), c.abort()), silence);
  };
  heard();
  try {
    const r = await fetch(s.url, {
      method: s.method,
      headers: s.headers,
      signal: c.signal,
      cache: "no-store",
      // The session cookie goes only to this origin.
      credentials: "same-origin",
      redirect: "error",
    });
    const parts: Uint8Array[] = [];
    let length = 0;
    const reader = r.body?.getReader();
    for (;;) {
      heard();
      const next = await reader?.read();
      if (!next || next.done) break;
      parts.push(next.value);
      length += next.value.length;
    }
    if (parts.length === 1) return { status: r.status, bytes: parts[0] };
    const bytes = new Uint8Array(length);
    let at = 0;
    for (const p of parts) {
      bytes.set(p, at);
      at += p.length;
    }
    return { status: r.status, bytes };
  } catch (e) {
    throw silent ? new Silent("no answer from the service") : e;
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", stop);
  }
}

/** Sends data. Only XMLHttpRequest tells that the data still moves. */
function send(s: Signed, body: Uint8Array, signal: AbortSignal | undefined, silence: number) {
  return new Promise<{ status: number; bytes: Uint8Array }>((resolve, reject) => {
    const x = new XMLHttpRequest();
    let timer = 0;
    const finish = (end: () => void) => {
      clearTimeout(timer);
      signal?.removeEventListener("abort", stop);
      end();
    };
    const stop = () => finish(() => (x.abort(), reject(new DOMException("aborted", "AbortError"))));
    const heard = () => {
      clearTimeout(timer);
      timer = self.setTimeout(() => finish(() => (x.abort(), reject(new Silent("no answer from the service")))), silence);
    };
    if (signal?.aborted) return stop();
    signal?.addEventListener("abort", stop);
    x.open(s.method, s.url);
    x.responseType = "arraybuffer";
    for (const [k, v] of Object.entries(s.headers)) x.setRequestHeader(k, v);
    x.upload.onprogress = heard;
    x.onload = () => finish(() => resolve({ status: x.status, bytes: new Uint8Array(x.response ?? new ArrayBuffer(0)) }));
    x.onerror = () => finish(() => reject(new TypeError("the connection failed")));
    heard();
    x.send(body as Uint8Array<ArrayBuffer>);
  });
}

/** A request about the state of the vault, whose wait the page tells. */
async function control(s: Signed) {
  post({ t: "asked", open: 1 });
  try {
    return await exchange(s, null, undefined, PATIENCE);
  } finally {
    post({ t: "asked", open: -1 });
  }
}

// -- previews that this browser can make -------------------------------------------

const ROLES: Record<string, number> = { placeholder: 32, thumbnail: 320, preview: 1600 };

async function previews(file: Blob, item: string, version: string, media: string | null) {
  const vault = core.call({ op: "vault" });
  if (media === "image-previews" && vault.derive && file.size < 100 << 20) {
    try {
      const picture = await createImageBitmap(file, { imageOrientation: "from-image" });
      if (picture.width * picture.height <= 200_000_000) {
        const items = [];
        const parts: Uint8Array[] = [];
        for (const [role, edge] of Object.entries(ROLES)) {
          const scale = Math.min(1, edge / Math.max(picture.width, picture.height));
          const w = Math.max(1, Math.round(picture.width * scale));
          const h = Math.max(1, Math.round(picture.height * scale));
          const canvas = new OffscreenCanvas(w, h);
          const g = canvas.getContext("2d")!;
          g.imageSmoothingQuality = "high";
          // JPEG has no transparency, which would turn black.
          g.fillStyle = "#fff";
          g.fillRect(0, 0, w, h);
          g.drawImage(picture, 0, 0, w, h);
          // A new encoding carries no EXIF and no position.
          const blob = await canvas.convertToBlob({ type: "image/jpeg", quality: 0.82 });
          const bytes = new Uint8Array(await blob.arrayBuffer());
          items.push({ role, length: bytes.length, width: w, height: h, contentType: "image/jpeg" });
          parts.push(bytes);
        }
        picture.close();
        const all = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
        let at = 0;
        for (const p of parts) {
          all.set(p, at);
          at += p.length;
        }
        core.callWith({ op: "publishPreviews", id: item, version, items }, all);
        post({ t: "previews", version });
        // The tags of the picture are for another device to extract.
        if (vault.contribute) core.call({ op: "requestIndex", id: item, version });
        return;
      }
    } catch {
      // This browser cannot decode it; another device may.
    }
  }
  if (vault.contribute) core.call({ op: "requestPreviews", id: item, version });
}

// -- verified reads ----------------------------------------------------------------

const aborts = new Map<number, AbortController>();
/** Verified plaintext segments that a player reads around in. */
const cache = new Map<string, Uint8Array>();
const CACHE_BYTES = 96 << 20;

function remember(key: string, bytes: Uint8Array) {
  cache.delete(key);
  cache.set(key, bytes);
  let total = [...cache.values()].reduce((n, b) => n + b.length, 0);
  for (const [k, b] of cache) {
    if (total <= CACHE_BYTES || k === key) break;
    cache.delete(k);
    total -= b.length;
  }
}

/** Opens what the storage sent. It is damaged when it does not open. */
function opened(req: Record<string, unknown>, object: Uint8Array) {
  try {
    return core.callWith(req, object).data;
  } catch (e) {
    if (["access", "missing"].includes((e as DriveError).kind)) throw e;
    throw new Damaged(`a part of the file is damaged in the storage: ${(e as Error).message}`);
  }
}

/** Parts that are on their way because the page will ask for them. */
const coming = new Map<string, Promise<unknown>>();
function readAhead(item: string, version: string, index: number) {
  const key = `${version}/${index}`;
  if (cache.has(key) || coming.has(key)) return;
  const p = readSegment(item, version, index).catch(() => {}).finally(() => coming.delete(key));
  coming.set(key, p);
}

const CRC = new Uint32Array(1024);
for (let i = 0; i < 256; i++) {
  let c = i;
  for (let k = 0; k < 8; k++) c = c & 1 ? (c >>> 1) ^ 0xedb88320 : c >>> 1;
  CRC[i] = c;
}
for (let i = 256; i < 1024; i++) CRC[i] = (CRC[i - 256] >>> 8) ^ CRC[CRC[i - 256] & 255];
/** The CRC-32 of a ZIP archive, four bytes at a time. */
function crc32(before: number, b: Uint8Array) {
  let c = ~before;
  let i = 0;
  for (const end = b.length - 3; i < end; i += 4) {
    c ^= b[i] | (b[i + 1] << 8) | (b[i + 2] << 16) | (b[i + 3] << 24);
    c = CRC[768 + (c & 255)] ^ CRC[512 + ((c >>> 8) & 255)] ^ CRC[256 + ((c >>> 16) & 255)] ^ CRC[c >>> 24];
  }
  for (; i < b.length; i++) c = CRC[(c ^ b[i]) & 255] ^ (c >>> 8);
  return ~c >>> 0;
}
const sums = new Map<number, number>();

async function readSegment(item: string, version: string, index: number, signal?: AbortSignal, copy?: Copy, fresh = false) {
  const key = `${copy ? `${copy}/` : ""}${version}/${index}`;
  const hit = !fresh && cache.get(key);
  if (hit) {
    remember(key, hit);
    return hit;
  }
  for (let attempt = 0; ; attempt++) {
    try {
      const s = core.call({ op: copy ? "pieceRequest" : "segmentRequest", id: item, version, index, copy });
      const object = await exchange(s, null, signal);
      const data = opened({ op: copy ? "pieceOpen" : "segmentOpen", id: item, version, index, copy }, object);
      if (!fresh) remember(key, data);
      return data;
    } catch (e) {
      if (e instanceof Refused && e.code === "objectMissing")
        throw new Damaged("the storage no longer has a part of this file");
      if (signal?.aborted || !transient(e) || attempt >= 4) throw e;
      await pause(500 * 2 ** attempt);
    }
  }
}

/** The encrypted previews that this browser keeps, by version and role. The
 *  core verifies each one again when it opens it. */
let SEALED = "sealed-previews";
const SEALED_COUNT = 4000;
let shelf: Promise<Cache | null> | undefined;
/** False on a browser that keeps nothing after its tab closes. */
let keeps = true;
const kept = () => (keeps && "caches" in self ? (shelf ??= caches.open(SEALED).catch(() => null)) : Promise.resolve(null));
let stored = 0;
async function keep(name: string, bytes: Uint8Array) {
  const c = await kept();
  if (!c) return;
  await c.put(name, new Response(bytes as BodyInit));
  // The oldest go first; counting each time would cost more than it saves.
  if (++stored % 200 === 1) {
    const all = await c.keys();
    for (const k of all.slice(0, Math.max(0, all.length - SEALED_COUNT))) await c.delete(k);
  }
}

const fetches = new uploads.Slots(12);
/** Previews of an earlier recipe that got such pictures wrong are made again
 *  when they are looked at, one after the other. */
const again = new Set<string>();
let remaking: Promise<unknown> = Promise.resolve();
function remake(item: string, version: string) {
  if (again.has(version)) return;
  again.add(version);
  remaking = remaking.then(async () => {
    const plan = core.call({ op: "readPlan", id: item, version });
    if (plan.size > 100 << 20) return;
    const parts: Uint8Array[] = [];
    for (let i = 0; i < plan.segments.length; i++) parts.push(await readSegment(item, version, i));
    await previews(new Blob(parts as BlobPart[]), item, version, "image-previews");
    const c = await kept();
    for (const role of Object.keys(ROLES)) await c?.delete(`/sealed/${version}/${role}`);
    post({ t: "previews", version });
  }).catch(() => {});
}

async function sidecar(item: string, version: string, role: string, signal: AbortSignal) {
  const name = `/sealed/${version}/${role}`;
  // The scrub sheet of a video comes with its measures.
  const op = role === "scrub" ? "scrubOpen" : "sidecarOpen";
  const c = await kept();
  const have = await c?.match(name).catch(() => undefined);
  if (have) {
    const r = core.callWith({ op, id: item, version, role }, new Uint8Array(await have.arrayBuffer()));
    if (r.ok.state === "ready") {
      if (r.ok.again) remake(item, version);
      return r;
    }
    // Its maker lost the right to it, or the copy is damaged.
    await c!.delete(name);
  }
  if (!(await fetches.take(signal))) throw new DOMException("aborted", "AbortError");
  let list: Uint8Array;
  try {
    if (signal.aborted) throw new DOMException("aborted", "AbortError");
    list = await exchange(core.call({ op: "sidecarsRequest", id: item, version, role }), null, signal);
  } finally {
    fetches.give();
  }
  const r = core.callWith({ op, id: item, version, role }, list);
  // A pending preview is asked for again next time.
  if (r.ok.state === "ready") void keep(name, list).catch(() => {});
  if (r.ok.again) remake(item, version);
  return r;
}

/** The content index of the search. It is read beside everything else, and
 *  the search uses the former one until this is through. A page of records
 *  that nothing more is added to stays in the cache, encrypted. */
let reading: Promise<void> | undefined;
let lookedAt = 0;
let lookedHead = -1;
/** The wait before the next look, longer while nothing new comes. */
let lookPause = 3000;
/** When the page last asked for a search or the state of the index. */
let wanted = 0;
/** Whether files are without their fragment, as the last answer said. */
let short = false;
const isShort = (c?: { content: ContentCoverage }) => !!c && c.content.indexed < c.content.covered;
const indexState: IndexState = { reading: false, waiting: 0, shown: 0, error: "" };
function tellIndex(more: Partial<IndexState>) {
  Object.assign(indexState, more);
  post({ t: "index", state: { ...indexState } });
}
function readIndex(rebuild = false) {
  if (reading) return rebuild ? (reading = reading.then(() => readPages(true)).finally(() => (reading = undefined))) : reading;
  return (reading = readPages(rebuild).finally(() => (reading = undefined)));
}
async function readPages(rebuild: boolean) {
  tellIndex({ reading: true, error: "" });
  try {
    const c = await kept();
    if (rebuild) {
      core.call({ op: "fragmentsReset" });
      for (const k of (await c?.keys()) ?? []) if (new URL(k.url).pathname.startsWith("/sealed-index/")) await c!.delete(k);
    }
    let changed = lookedAt === 0 || rebuild;
    for (let more = true; more; ) {
      const signed = core.call({ op: "fragmentsRequest" });
      const name = `/sealed-index/${signed.after || "first"}`;
      const have = await c?.match(name).catch(() => undefined);
      const page = have ? new Uint8Array(await have.arrayBuffer()) : await exchange(signed, null);
      // The history after the page: it holds every version of the page.
      // The page hears of a change that this look found: its own next look
      // finds the head already read.
      if (!have && (await refresh()).changed) post({ t: "changed" });
      const r = core.callWith({ op: "fragmentsOpen" }, page).ok;
      more = r.more;
      changed ||= r.added > 0;
      // Nothing of a purged file stays here.
      if (have && r.gone) await c!.delete(name);
      else if (!have && more && !r.gone) void keep(name, page).catch(() => {});
    }
    if (rebuild) {
      for (let left = 1; left > 0; ) {
        const r = core.call({ op: "fragmentsAsk" });
        left = r.left;
        tellIndex({ waiting: r.waiting + r.left });
        await pause(0);
      }
    } else if (indexState.waiting) {
      const { waiting } = core.call({ op: "fragmentsAsk" });
      tellIndex({ waiting });
    }
    const { head } = core.call({ op: "vault" });
    if (changed || lookedHead !== head) {
      const { coverage } = core.call({ op: "fragmentsShow" });
      short = isShort(coverage);
      tellIndex({ coverage, shown: indexState.shown + 1 });
    }
    lookedHead = head;
    lookPause = changed ? 3000 : Math.min(Date.now() - wanted < 60_000 ? 6000 : 60_000, lookPause * 2);
    tellIndex({ reading: false });
  } catch (e) {
    // An older service has no such list, and names are searched as before.
    const old = e instanceof Refused && e.status === 404;
    lookPause = 60_000;
    tellIndex({ reading: false, error: old ? "" : errorOf(e).message });
  } finally {
    lookedAt = Date.now();
    setTimeout(indexDue);
  }
}
/** Looks for new fragments when they are due. While files are without
 *  theirs and somebody searches, it goes on looking by itself. */
let next: ReturnType<typeof setTimeout> | undefined;
function indexDue() {
  const open = short || indexState.waiting > 0;
  const wait = lookedAt + (open ? lookPause : 30_000) - Date.now();
  clearTimeout(next);
  if (wait <= 0) return void readIndex();
  if (indexState.waiting || (short && Date.now() - wanted < 300_000)) next = setTimeout(indexDue, wait);
}

/** Asks for the head beside the core, which works only when it moved, or
 *  when the service refuses the head: then the history itself is asked for.
 *  Without any answer there is nothing more to ask. */
async function refresh() {
  let head: Uint8Array;
  try {
    head = await control(core.call({ op: "headRequest" }));
  } catch (e) {
    if (!(e instanceof Refused) || e.status === 401) throw e;
    return core.call({ op: "refresh" });
  }
  const { ok } = core.callWith({ op: "headSame" }, head);
  return ok.same ? { head: ok.head, changed: false, verifiedAt: ok.verifiedAt } : core.call({ op: "refresh" });
}

async function pairings() {
  const answer = await control(core.call({ op: "pairingsRequest" }));
  return core.callWith({ op: "pairingsOpen" }, answer).ok;
}

/** The uploads of other devices into a folder. An older service has none. */
async function uploading(folder: string) {
  try {
    const answer = await control(core.call({ op: "pendingRequest" }));
    return core.callWith({ op: "pendingOpen", folder }, answer).ok;
  } catch (e) {
    if (e instanceof Refused && e.status === 404) return { uploading: [] };
    throw e;
  }
}

async function coverage() {
  const answer = await control(core.call({ op: "coverageRequest" }));
  core.call({ op: "answered" });
  return JSON.parse(new TextDecoder().decode(answer));
}

/** The plan of a streaming copy of a video, when there is one. */
async function copyPlan(item: string, version: string, copy: Copy, signal: AbortSignal) {
  const list = await exchange(core.call({ op: "sidecarsRequest", id: item, version, role: copy }), null, signal);
  return { ok: core.callWith({ op: "proxyPlan", id: item, version, copy }, list).ok };
}

/** Lends one version of a video to the converter of the server. */
async function lend(item: string, version: string, lines: number) {
  for (let again = true; ; again = false) {
    const { publicKey } = JSON.parse(new TextDecoder().decode(await exchange(core.call({ op: "converterRequest" }), null)));
    const { ok, data } = core.callWith({ op: "lend", id: item, version, converter: publicKey, lines }, new Uint8Array(0));
    try {
      const answer = await exchange(ok as Signed, data!);
      const facts = core.callWith({ op: "lendOpen" }, answer).ok;
      return { ...facts, back: core.call({ op: "takeBackRequest" }) };
    } catch (e) {
      // A converter that started anew has another key.
      if (!again || !(e instanceof Refused) || e.code !== "converterRestarted") throw e;
    }
  }
}

/** The next piece from the converter. */
async function converted(run: number, piece: number, at: number) {
  for (let attempt = 0; ; ) {
    try {
      const { status, bytes } = await ask(core.call({ op: "convertedRequest", run, piece, at }), null);
      if (status === 202) continue;
      const data = status === 204 ? undefined : core.callWith({ op: "convertedOpen" }, bytes).data;
      return { ok: { back: core.call({ op: "takeBackRequest" }) }, data };
    } catch (e) {
      if (!transient(e) || attempt >= 4) throw e;
      await pause(500 * 2 ** attempt++);
    }
  }
}

/** Reads the whole version back from the storage and compares its whole-file digest. */
async function verify(item: string, version: string, signal?: AbortSignal) {
  const plan = core.call({ op: "readPlan", id: item, version });
  const digest = core.call({ op: "verifyStart" }).verify;
  for (let i = 0; i < plan.segments.length; i++) {
    const bytes = await readSegment(item, version, i, signal, undefined, true);
    core.callWith({ op: "verifyUpdate", verify: digest }, bytes);
  }
  const end = core.call({ op: "verifyFinish", verify: digest, id: item, version });
  return { matches: end.matches, size: plan.size, at: Date.now() };
}

// -- messages ------------------------------------------------------------------------

function errorOf(e: unknown) {
  const kind = away(e)
    ? "network"
    : e instanceof Refused
      ? e.status === 401 || e.status === 403
        ? "authentication"
        : "access"
      : ((e as DriveError).kind ?? "error");
  return { kind, message: (e as Error).message ?? String(e) };
}

async function answer(id: number, work: () => Promise<{ ok?: any; data?: Uint8Array }>) {
  try {
    const r = await work();
    // A copy goes out, so that the cache keeps its own bytes.
    const data = r.data ? r.data.slice() : undefined;
    post({ t: "answer", id, ok: r.ok ?? {}, data }, data ? [data.buffer] : []);
  } catch (e) {
    post({ t: "answer", id, error: errorOf(e) });
  } finally {
    aborts.delete(id);
  }
}

function abortable(id: number) {
  const c = new AbortController();
  aborts.set(id, c);
  return c.signal;
}

self.onmessage = async (event: MessageEvent<ToWorker>) => {
  const m = event.data;
  await loading;
  switch (m.t) {
    case "call":
      return answer(m.id, async () => {
        if (m.req.op === "refresh") return { ok: await refresh() };
        if (m.req.op === "coverage") return { ok: await coverage() };
        if (m.req.op === "pairings") return { ok: await pairings() };
        if (m.req.op === "uploading") return { ok: await uploading(m.req.folder as string) };
        if (m.req.op === "rebuildIndex") {
          void readIndex(true);
          return { ok: {} };
        }
        if (m.req.op === "index" || m.req.op === "search") {
          if (m.req.op === "index" || m.req.query) wanted = Date.now();
          lookPause = 3000;
          if (m.req.op === "index") return indexDue(), { ok: {} };
        }
        const r = core.callWith(m.req, m.input ?? new Uint8Array(0));
        if (m.req.op === "search") {
          short = isShort(r.ok.coverage);
          indexDue();
        }
        return { ok: r.ok, data: r.data };
      });
    case "upload":
      return void uploads.add(m);
    case "pause":
    case "resume":
    case "cancel":
      return uploads.steer(m);
    case "nudge":
      return uploads.nudge();
    case "limit":
      return uploads.limitTo(m.bytesPerSecond);
    case "keepNothing":
      keeps = false;
      return;
    case "shelf":
      SEALED = m.name;
      return;
    case "segment":
      return answer(m.id, async () => {
        await coming.get(`${m.version}/${m.index}`);
        const data = await readSegment(m.item, m.version, m.index, abortable(m.id), m.copy);
        if (m.verify !== undefined) {
          core.callWith({ op: "verifyUpdate", verify: m.verify }, data);
          sums.set(m.verify, crc32(sums.get(m.verify) ?? 0, data));
        }
        return { data };
      });
    case "ahead":
      return readAhead(m.item, m.version, m.index);
    case "checked":
      return answer(m.id, async () => {
        const { matches } = core.call({ op: "verifyFinish", verify: m.verify, id: m.item, version: m.version });
        const crc = sums.get(m.verify) ?? 0;
        sums.delete(m.verify);
        return { ok: { matches, crc } };
      });
    case "copyPlan":
      return answer(m.id, () => copyPlan(m.item, m.version, m.copy, abortable(m.id)));
    case "convertible":
      return answer(m.id, async () => {
        try {
          await exchange(core.call({ op: "converterRequest" }), null);
          return { ok: { yes: true } };
        } catch (e) {
          if (e instanceof Refused) return { ok: { yes: false } };
          throw e;
        }
      });
    case "lend":
      return answer(m.id, async () => ({ ok: await lend(m.item, m.version, m.lines) }));
    case "converted":
      return answer(m.id, () => converted(m.run, m.piece, m.at));
    case "fetches":
      return answer(m.id, async () => ({ ok: await web.list() }));
    case "fetchLook":
      return answer(m.id, async () => ({ ok: await web.look(m.of) }));
    case "fetchStart":
      return answer(m.id, async () => ({ ok: await web.start(m.look, { folder: m.folder, name: m.name, unzip: m.unzip }) }));
    case "fetchAgain":
      return answer(m.id, async () => (await web.again(m.fetch), {}));
    case "fetchEnd":
      return answer(m.id, async () => (await web.end(m.fetch), {}));
    case "sidecar":
      return answer(m.id, () => sidecar(m.item, m.version, m.role, abortable(m.id)));
    case "verify":
      return answer(m.id, async () => ({ ok: await verify(m.item, m.version, abortable(m.id)) }));
    case "abort":
      aborts.get(m.id)?.abort();
      return;
  }
};

loading.then(
  () => post({ t: "ready" }),
  () => post({ t: "dead" }),
);
