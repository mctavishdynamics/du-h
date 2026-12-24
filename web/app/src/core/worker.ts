// The core worker: it holds the client core (WebAssembly) with the keys of
// an unlocked device, off the main thread. Control requests block here;
// segments move with fetch beside them, so browsing goes on during a
// transfer. Locking ends the worker and its memory with it.

import wasmUrl from "../../../drive_web.wasm?url";
import { DriveError, load, type Module } from "../../../drive.mjs";
import type { Collision, FromWorker, Job, Seen, ToWorker } from "./types";

declare const self: DedicatedWorkerGlobalScope;

const post = (m: FromWorker, transfer: Transferable[] = []) => self.postMessage(m, transfer);

/** One blocking request: only a dedicated worker may send one. */
function http(
  head: { method: string; url: string; headers: Record<string, string> },
  body: Uint8Array,
  limit: number,
) {
  const x = new XMLHttpRequest();
  x.open(head.method, head.url, false);
  x.responseType = "arraybuffer";
  for (const [k, v] of Object.entries(head.headers)) x.setRequestHeader(k, v);
  x.send(head.method === "GET" ? null : (body as Uint8Array<ArrayBuffer>));
  const answer = new Uint8Array(x.response ?? new ArrayBuffer(0));
  if (x.status === 0) throw new Error("no answer from the service");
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
})();

// -- small tools -----------------------------------------------------------------

class Stopped extends Error {}

const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** At most `n` tasks at once. */
class Slots {
  private waiting: (() => void)[] = [];
  constructor(private free: number) {}
  async take() {
    if (this.free > 0) this.free--;
    else await new Promise<void>((r) => this.waiting.push(r));
  }
  give() {
    const next = this.waiting.shift();
    if (next) next();
    else this.free++;
  }
}

/** The bytes per second that uploads may use; 0 is no limit. */
let limit = 0;
let budgetAt = 0;
async function throttle(bytes: number) {
  if (!limit) return;
  const now = performance.now();
  budgetAt = Math.max(budgetAt, now) + (bytes / limit) * 1000;
  const wait = budgetAt - now - (bytes / limit) * 1000;
  if (wait > 0) await pause(wait);
}

type Signed = { method: string; url: string; headers: Record<string, string> };

class Refused extends Error {
  constructor(
    public status: number,
    public code: string,
    message: string,
  ) {
    super(message);
  }
}

async function exchange(s: Signed, body: Uint8Array | null, signal?: AbortSignal) {
  const r = await fetch(s.url, {
    method: s.method,
    headers: s.headers,
    body: body as BodyInit | null,
    signal,
    cache: "no-store",
    // The session cookie goes only to this origin.
    credentials: "same-origin",
    redirect: "error",
  });
  if (!r.ok) {
    const p = await r.json().catch(() => ({}));
    throw new Refused(r.status, p.code ?? "http", p.title ?? `status ${r.status}`);
  }
  return new Uint8Array(await r.arrayBuffer());
}

const transient = (e: unknown) =>
  e instanceof TypeError || (e instanceof Refused && (e.status === 429 || e.status >= 500));

// -- uploads ---------------------------------------------------------------------

/** Segments in flight across all uploads, and uploads at once. */
const segments = new Slots(4);
const uploads = new Slots(3);

interface Running {
  job: Job;
  file: File;
  folder: string;
  collision: Collision;
  seen: Seen;
  saved?: Uint8Array;
  upload?: string;
  segmentBytes: number;
  /** The next segment to seal, and the ones with a receipt. */
  next: number;
  confirmed: Set<number>;
  wanted: "run" | "pause" | "cancel";
  wake: (() => void)[];
  abort: AbortController;
  started: number;
  moved: number;
  sealed: boolean;
}
const jobs = new Map<string, Running>();

function report(r: Running, state?: Job["state"], reason?: string) {
  if (state) r.job.state = state;
  if (reason !== undefined) r.job.reason = reason;
  const elapsed = (performance.now() - r.started) / 1000;
  r.job.speed = r.started && elapsed > 0 ? r.moved / elapsed : 0;
  post({ t: "job", job: { ...r.job } });
}

/** Stops here while the job is paused; throws when it is canceled. */
async function gate(r: Running) {
  while (r.wanted === "pause") {
    if (r.job.state !== "paused")
      report(r, "paused", "Paused here. The service keeps what it has for 30 days.");
    await new Promise<void>((w) => r.wake.push(w));
  }
  if (r.wanted === "cancel") throw new Stopped();
}

async function chunk(r: Running, index: number) {
  const from = index * r.segmentBytes;
  const blob = r.file.slice(from, Math.min(r.file.size, from + r.segmentBytes));
  try {
    return new Uint8Array(await blob.arrayBuffer());
  } catch {
    throw new DriveErrorLike("source changed: the file can no longer be read; choose it again");
  }
}

class DriveErrorLike extends Error {
  kind = "invalid";
}

/** Sends sealed bytes until they have a receipt. */
async function deliver(r: Running, index: number, first: Signed, body: Uint8Array, plain: number) {
  let signed: Signed | null = first;
  for (let attempt = 0; ; attempt++) {
    await gate(r);
    try {
      // The same sealed bytes again need a fresh signature: the service
      // takes each one once.
      signed ??= core.call({ op: "uploadSign", upload: r.upload!, index }) as Signed;
      await throttle(body.length);
      const sent: Signed = signed;
      signed = null;
      const answer = await exchange(sent, body, r.abort.signal);
      const receipt = JSON.parse(new TextDecoder().decode(answer));
      const { data } = core.callWith({ op: "uploadConfirm", upload: r.upload!, index, receipt });
      r.saved = data;
      r.confirmed.add(index);
      r.job.done += plain;
      r.moved += plain;
      post({
        t: "saved",
        job: r.job.id,
        data: data.slice(),
        name: r.job.name,
        size: r.file.size,
        mtimeMs: r.file.lastModified,
      });
      report(r, "transferring", "");
      return;
    } catch (e) {
      if (r.wanted === "cancel") throw new Stopped();
      if (r.wanted === "pause") continue;
      if (!transient(e)) throw e;
      r.job.retries++;
      r.job.retried += plain;
      const wait = Math.min(30_000, 500 * 2 ** Math.min(attempt, 6));
      report(r, "waitingForNetwork", `The service did not answer; next try in ${Math.ceil(wait / 1000)} s.`);
      await Promise.race([pause(wait), new Promise<void>((w) => r.wake.push(w))]);
    }
  }
}

async function transfer(r: Running) {
  report(r, "preparing", r.saved ? "Checking the chosen file against what was sent." : "");
  if (!r.upload) {
    if (r.saved) {
      const { ok } = core.callWith({ op: "uploadResume" }, r.saved);
      if (ok.size !== r.file.size)
        throw new DriveErrorLike("source changed: the chosen file has another size");
      r.upload = ok.upload;
      r.segmentBytes = ok.segmentBytes;
      ok.confirmed.forEach((c: boolean, i: number) => c && r.confirmed.add(i));
    } else {
      const s = core.call({
        op: "uploadStart",
        id: r.folder,
        name: r.job.name,
        size: r.file.size,
        mtimeMs: r.file.lastModified,
      });
      r.upload = s.upload;
      r.segmentBytes = s.segmentBytes;
    }
  }
  const count = Math.ceil(r.file.size / r.segmentBytes);
  r.started = performance.now();
  const flying = new Set<Promise<void>>();
  let failed: unknown = null;
  while (r.next < count && !failed) {
    await gate(r);
    const index = r.next;
    if (r.confirmed.has(index)) {
      const plain = await chunk(r, index);
      core.callWith({ op: "uploadRehash", upload: r.upload!, index }, plain);
      r.job.done += plain.length;
      r.next++;
      report(r);
      continue;
    }
    await segments.take();
    let handed = false;
    try {
      await gate(r);
      const plain = await chunk(r, index);
      const { ok, data } = core.callWith({ op: "uploadSeal", upload: r.upload!, index }, plain);
      r.next++;
      report(r, "transferring", "");
      handed = true;
      const size = plain.length;
      const p = deliver(r, index, ok, data, size)
        .catch((e) => {
          failed ??= e;
          r.abort.abort();
          r.abort = new AbortController();
        })
        .finally(() => {
          segments.give();
          flying.delete(p);
        });
      flying.add(p);
    } finally {
      if (!handed) segments.give();
    }
  }
  await Promise.all(flying);
  if (failed) throw failed;
}

async function publish(r: Running) {
  await gate(r);
  report(r, "publishing", "Saving recovery record");
  // Let the page paint before the core blocks.
  await pause(0);
  const f = core.call({ op: "uploadFinish", upload: r.upload!, collision: r.collision, ...r.seen });
  r.job.item = f.id;
  return f;
}

async function runUpload(r: Running) {
  await uploads.take();
  try {
    if (!r.sealed) {
      await gate(r);
      await transfer(r);
      r.sealed = true;
    }
    const f = await publish(r);
    post({ t: "saved", job: r.job.id, data: null, name: "", size: 0, mtimeMs: 0 });
    report(r, "complete", "");
    jobs.delete(r.job.id);
    post({ t: "changed" });
    if (f.media && f.id) await previews(r.file, f.id, f.version, f.media).catch(() => {});
  } catch (e) {
    if (e instanceof Stopped) {
      if (r.upload) {
        try {
          core.call({ op: "uploadCancel", upload: r.upload });
        } catch {
          // The session expires at the service by itself.
        }
      }
      post({ t: "saved", job: r.job.id, data: null, name: "", size: 0, mtimeMs: 0 });
      jobs.delete(r.job.id);
      report(r, "canceled", "Nothing was published.");
      return;
    }
    const m = (e as Error).message ?? String(e);
    r.job.error = m;
    if (/name collision/.test(m)) report(r, "blocked", "A file with this name exists now.");
    else if (/source changed/.test(m)) report(r, "blocked", m.replace(/^.*source changed/, "Source changed"));
    else if (/quotaExceeded/.test(m)) report(r, "blocked", "The vault's quota is full.");
    else if (e instanceof Refused && e.status === 401) report(r, "blocked", "The account session ended; sign in again.");
    else if (/unreachable|no answer/.test(m)) report(r, "blocked", "The service is unreachable; try again.");
    else report(r, "failed", m);
  } finally {
    uploads.give();
  }
}

// -- previews that this browser can make -------------------------------------------

const ROLES: Record<string, number> = { placeholder: 32, thumbnail: 320, preview: 1600 };

async function previews(file: Blob, item: string, version: string, media: string) {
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
        post({ t: "changed" });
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

async function readSegment(item: string, version: string, index: number, signal?: AbortSignal, copy = false) {
  const key = `${copy ? "copy/" : ""}${version}/${index}`;
  const hit = cache.get(key);
  if (hit) {
    remember(key, hit);
    return hit;
  }
  for (let attempt = 0; ; attempt++) {
    try {
      const s = core.call({ op: copy ? "pieceRequest" : "segmentRequest", id: item, version, index });
      const object = await exchange(s, null, signal);
      const { data } = core.callWith({ op: copy ? "pieceOpen" : "segmentOpen", id: item, version, index }, object);
      remember(key, data);
      return data;
    } catch (e) {
      if (signal?.aborted || !transient(e) || attempt >= 4) throw e;
      await pause(500 * 2 ** attempt);
    }
  }
}

/** The encrypted previews that this browser keeps, by version and role. The
 *  core verifies each one again when it opens it. */
const SEALED = "sealed-previews";
const SEALED_COUNT = 4000;
const kept = "caches" in self ? caches.open(SEALED).catch(() => null) : Promise.resolve(null);
let stored = 0;
async function keep(name: string, bytes: Uint8Array) {
  const c = await kept;
  if (!c) return;
  await c.put(name, new Response(bytes as BodyInit));
  // The oldest go first; counting each time would cost more than it saves.
  if (++stored % 200 === 1) {
    const all = await c.keys();
    for (const k of all.slice(0, Math.max(0, all.length - SEALED_COUNT))) await c.delete(k);
  }
}

const fetches = new Slots(12);
async function sidecar(item: string, version: string, role: string, signal: AbortSignal) {
  const name = `/sealed/${version}/${role}`;
  const c = await kept;
  const have = await c?.match(name).catch(() => undefined);
  if (have) {
    const r = core.callWith({ op: "sidecarOpen", id: item, version, role }, new Uint8Array(await have.arrayBuffer()));
    if (r.ok.state === "ready") return r;
    // Its maker lost the right to it, or the copy is damaged.
    await c!.delete(name);
  }
  await fetches.take();
  let list: Uint8Array;
  try {
    if (signal.aborted) throw new DOMException("aborted", "AbortError");
    list = await exchange(core.call({ op: "sidecarsRequest", id: item, version, role }), null, signal);
  } finally {
    fetches.give();
  }
  const r = core.callWith({ op: "sidecarOpen", id: item, version, role }, list);
  // A pending preview is asked for again next time.
  if (r.ok.state === "ready") void keep(name, list).catch(() => {});
  return r;
}

/** Asks for the head beside the core, which works only when it moved. */
async function refresh() {
  const head = await exchange(core.call({ op: "headRequest" }), null);
  const { ok } = core.callWith({ op: "headSame" }, head);
  return ok.same ? { head: ok.head, changed: false } : core.call({ op: "refresh" });
}

async function coverage() {
  const answer = await exchange(core.call({ op: "coverageRequest" }), null);
  return JSON.parse(new TextDecoder().decode(answer));
}

/** The plan of the streaming copy of a video, when there is one. */
async function copyPlan(item: string, version: string, signal: AbortSignal) {
  const list = await exchange(core.call({ op: "sidecarsRequest", id: item, version, role: "proxy" }), null, signal);
  return { ok: core.callWith({ op: "proxyPlan", id: item, version }, list).ok };
}

/** Reads the whole version back and compares its whole-file digest. */
async function verify(item: string, version: string) {
  const plan = core.call({ op: "readPlan", id: item, version });
  const digest = core.call({ op: "verifyStart" }).verify;
  for (let i = 0; i < plan.segments.length; i++) {
    const bytes = await readSegment(item, version, i);
    core.callWith({ op: "verifyUpdate", verify: digest }, bytes);
  }
  const end = core.call({ op: "verifyFinish", verify: digest, id: item, version });
  return { matches: end.matches, size: plan.size, at: Date.now() };
}

// -- messages ------------------------------------------------------------------------

function errorOf(e: unknown) {
  const kind =
    e instanceof Refused
      ? e.status === 401 || e.status === 403
        ? "authentication"
        : "access"
      : ((e as DriveError).kind ?? (e instanceof TypeError ? "access" : "error"));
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
        const r = core.callWith(m.req, m.input ?? new Uint8Array(0));
        return { ok: r.ok, data: r.data };
      });
    case "upload": {
      const r: Running = {
        job: m.job,
        file: m.file,
        folder: m.folder,
        collision: m.collision,
        saved: m.saved,
        seen: m.seen ?? {},
        segmentBytes: 1,
        next: 0,
        confirmed: new Set(),
        wanted: "run",
        wake: [],
        abort: new AbortController(),
        started: 0,
        moved: 0,
        sealed: false,
      };
      jobs.set(m.job.id, r);
      report(r, "queued", "");
      return void runUpload(r);
    }
    case "pause":
    case "resume":
    case "cancel": {
      const r = jobs.get(m.job);
      if (!r) return;
      const stuck = r.job.state === "blocked" || r.job.state === "failed";
      r.wanted = m.t === "resume" ? "run" : m.t;
      if (m.t === "resume" && m.collision) {
        // The owner chose for the destination as it is now.
        r.collision = m.collision;
        r.seen = {};
      }
      if (m.t !== "resume") {
        r.abort.abort();
        r.abort = new AbortController();
      }
      for (const w of r.wake.splice(0)) w();
      if (stuck && m.t !== "pause") {
        // The core hashes the file once in order, so a stuck upload starts
        // again from its saved state and keeps every receipt.
        if (!r.sealed) {
          r.upload = undefined;
          r.next = 0;
          r.confirmed.clear();
          r.job.done = 0;
        }
        void runUpload(r);
      }
      return;
    }
    case "limit":
      limit = m.bytesPerSecond;
      return;
    case "segment":
      return answer(m.id, async () => ({
        data: await readSegment(m.item, m.version, m.index, abortable(m.id), m.copy),
      }));
    case "copyPlan":
      return answer(m.id, () => copyPlan(m.item, m.version, abortable(m.id)));
    case "sidecar":
      return answer(m.id, () => sidecar(m.item, m.version, m.role, abortable(m.id)));
    case "verify":
      return answer(m.id, async () => ({ ok: await verify(m.item, m.version) }));
    case "abort":
      aborts.get(m.id)?.abort();
      return;
  }
};

loading.then(() => post({ t: "ready" }));
