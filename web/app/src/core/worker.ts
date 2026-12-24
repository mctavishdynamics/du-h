// The core worker: it holds the client core (WebAssembly) with the keys of
// an unlocked device, off the main thread. Control requests block here;
// segments move with fetch beside them, so browsing goes on during a
// transfer. Locking ends the worker and its memory with it.

import wasmUrl from "../../../drive_web.wasm?url";
import { DriveError, load, type Module } from "../../../drive.mjs";
import type { Collision, FromWorker, Job, ToWorker } from "./types";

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
})();

// -- small tools -----------------------------------------------------------------

/** The owner canceled the upload. */
class Stopped extends Error {}
/** The owner paused it; it gives its places back and waits. */
class Paused extends Error {}
/** The service did not answer in time. */
class Silent extends Error {
  kind = "network";
}
/** What the storage holds is not what was stored. */
class Damaged extends Error {
  kind = "integrity";
}

const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));
/** A pause that ends early when the signal does. */
const pauseOr = (ms: number, signal: AbortSignal) =>
  new Promise<void>((done) => {
    if (signal.aborted) return done();
    const end = () => {
      clearTimeout(timer);
      signal.removeEventListener("abort", end);
      done();
    };
    const timer = setTimeout(end, ms);
    signal.addEventListener("abort", end);
  });

/** At most `n` tasks at once. */
class Slots {
  private waiting: (() => void)[] = [];
  constructor(private free: number) {}
  /** True with a place, false when the signal ended the wait. */
  take(signal: AbortSignal): Promise<boolean> {
    if (signal.aborted) return Promise.resolve(false);
    if (this.free > 0) {
      this.free--;
      return Promise.resolve(true);
    }
    return new Promise((done) => {
      const go = () => {
        signal.removeEventListener("abort", stop);
        done(true);
      };
      const stop = () => {
        this.waiting = this.waiting.filter((w) => w !== go);
        done(false);
      };
      this.waiting.push(go);
      signal.addEventListener("abort", stop, { once: true });
    });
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
async function throttle(bytes: number, signal: AbortSignal) {
  if (!limit) return;
  const now = performance.now();
  const cost = (bytes / limit) * 1000;
  const start = Math.max(budgetAt, now);
  budgetAt = start + cost;
  if (start > now) await pauseOr(start - now, signal);
  // What is not sent after all leaves its time to others.
  if (signal.aborted) budgetAt -= cost;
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

/** The longest silence during a request that moves data. */
const SILENCE = 60_000;

/** One request beside the core. Data may take as long as it moves; only
 *  silence ends the request. */
async function exchange(s: Signed, body: Uint8Array | null, signal?: AbortSignal, silence = SILENCE) {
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
  return bytes;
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

/** No answer came from the service itself. */
const away = (e: unknown) =>
  e instanceof TypeError ||
  e instanceof Silent ||
  (e instanceof Refused && e.code === "http" && e.status >= 502) ||
  /the service is unreachable/.test((e as Error)?.message ?? "");

const transient = (e: unknown) => away(e) || (e instanceof Refused && (e.status === 429 || e.status >= 500));

// -- uploads ---------------------------------------------------------------------

/** Segments in flight across all uploads, uploads at once, and pictures that
 *  are drawn at once. */
const segments = new Slots(4);
const uploads = new Slots(3);
const drawings = new Slots(2);

interface Running {
  job: Job;
  file: File;
  folder: string;
  collision: Collision;
  saved?: Uint8Array;
  upload?: string;
  segmentBytes: number;
  /** The next segment to seal, and the ones with a receipt. */
  next: number;
  confirmed: Set<number>;
  wanted: "run" | "pause" | "cancel";
  /** Sealed segments that a pause kept from being sent. */
  unsent: Map<number, { body: Uint8Array; plain: number }>;
  wake: (() => void)[];
  /** Ends the waits and requests of the moment; a new one follows it. */
  abort: AbortController;
  started: number;
  moved: number;
  sealed: boolean;
  /** Waits for its revision, or is in it. */
  gathered: boolean;
}
const jobs = new Map<string, Running>();

function report(r: Running, state?: Job["state"], reason?: string) {
  if (state) r.job.state = state;
  if (reason !== undefined) r.job.reason = reason;
  const elapsed = (performance.now() - r.started) / 1000;
  r.job.speed = r.started && elapsed > 0 ? r.moved / elapsed : 0;
  post({ t: "job", job: { ...r.job } });
}

function paused(r: Running) {
  if (r.job.state === "paused") return;
  report(r, "paused", r.upload ? "Paused here. The service keeps what it has for 30 days." : "Paused before it started.");
}

/** Waits while the job is paused; throws when it is canceled. It holds no
 *  place meanwhile, so that other uploads go on. */
async function gate(r: Running) {
  while (r.wanted === "pause") {
    paused(r);
    await new Promise<void>((w) => r.wake.push(w));
  }
  check(r);
}

/** Throws when the owner wants something else than going on. */
function check(r: Running) {
  if (r.wanted === "cancel") throw new Stopped();
  if (r.wanted === "pause") throw new Paused();
}

function halt(r: Running) {
  r.abort.abort();
  r.abort = new AbortController();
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

/** Sends sealed bytes until they have a receipt, or a pause ends it. */
async function deliver(r: Running, index: number, first: Signed | null, body: Uint8Array, plain: number) {
  let signed = first;
  const signal = r.abort.signal;
  for (let attempt = 0; ; attempt++) {
    try {
      await throttle(body.length, signal);
      if (signal.aborted) return void r.unsent.set(index, { body, plain });
      // The same sealed bytes again need a fresh signature: the service
      // takes each one once.
      signed ??= core.call({ op: "uploadSign", upload: r.upload!, index }) as Signed;
      const sent: Signed = signed;
      signed = null;
      const answer = await exchange(sent, body, signal);
      const receipt = JSON.parse(new TextDecoder().decode(answer));
      const { data } = core.callWith({ op: "uploadConfirm", upload: r.upload!, index, receipt });
      r.saved = data;
      r.confirmed.add(index);
      r.job.done += plain;
      r.moved += plain;
      post({ t: "saved", job: r.job.id, data: data.slice() });
      if (r.wanted === "run") report(r, "transferring", "");
      else report(r);
      return;
    } catch (e) {
      if (signal.aborted) return void r.unsent.set(index, { body, plain });
      if (!transient(e)) throw e;
      r.job.retries++;
      r.job.retried += plain;
      const wait = Math.min(30_000, 500 * 2 ** Math.min(attempt, 6));
      report(r, "waitingForNetwork", `The service did not answer; next try in ${Math.ceil(wait / 1000)} s.`);
      await Promise.race([pauseOr(wait, signal), new Promise<void>((w) => r.wake.push(w))]);
    }
  }
}

async function transfer(r: Running) {
  if (!r.upload) {
    report(r, "preparing", r.saved ? "Checking the chosen file against what was sent." : "");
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
  // The first segment of this run may wait for a place.
  if (r.job.state === "queued") report(r, "preparing", "");
  const count = Math.ceil(r.file.size / r.segmentBytes);
  // The speed is that of this run: a pause does not count.
  r.started = performance.now();
  r.moved = 0;
  const flying = new Set<Promise<void>>();
  let failed: unknown = null;
  /** Sends in the place that the caller took. */
  const launch = (index: number, signed: Signed | null, body: Uint8Array, plain: number) => {
    const p = deliver(r, index, signed, body, plain)
      .catch((e) => {
        failed ??= e;
        halt(r);
      })
      .finally(() => {
        segments.give();
        flying.delete(p);
      });
    flying.add(p);
  };
  for (const [index, u] of [...r.unsent]) {
    if (!(await segments.take(r.abort.signal))) break;
    r.unsent.delete(index);
    report(r, "transferring", "");
    launch(index, null, u.body, u.plain);
  }
  while (r.next < count && !failed && r.wanted === "run") {
    const index = r.next;
    if (r.confirmed.has(index)) {
      const plain = await chunk(r, index);
      core.callWith({ op: "uploadRehash", upload: r.upload!, index }, plain);
      r.job.done += plain.length;
      r.next++;
      report(r);
      continue;
    }
    if (!(await segments.take(r.abort.signal))) continue;
    let handed = false;
    try {
      const plain = await chunk(r, index);
      if (failed || r.wanted !== "run") continue;
      const { ok, data } = core.callWith({ op: "uploadSeal", upload: r.upload!, index }, plain);
      r.next++;
      report(r, "transferring", "");
      handed = true;
      launch(index, ok, data, plain.length);
    } finally {
      if (!handed) segments.give();
    }
  }
  await Promise.all(flying);
  if (failed && r.wanted !== "cancel") throw failed;
  check(r);
  // A pause that ended again at once.
  if (r.next < count || r.unsent.size) throw new Paused();
}

async function publish(r: Running) {
  check(r);
  report(r, "publishing", "Saving recovery record");
  // Let the page paint before the core blocks.
  await pause(0);
  core.call({ op: "uploadManifest", upload: r.upload! });
  const f = await new Promise<Finished>((done, failed) => {
    r.gathered = true;
    ready.push({ r, done, failed });
    gatherReady();
  }).finally(() => (r.gathered = false));
  r.job.item = f.id;
  return f;
}

// -- small files together: one signed revision for what is ready ---------------------

interface Finished {
  id: string;
  version: string;
  media: string | null;
}
const ready: { r: Running; done: (f: Finished) => void; failed: (e: unknown) => void }[] = [];
/** The most files of one revision, and how long the first of them waits for
 *  others that are on their way. */
const TOGETHER = 50;
const GATHER = 3000;
let gatheredAt = 0;
let gatherTimer = 0;

function gatherReady() {
  if (!ready.length) return;
  if (!gatheredAt) gatheredAt = performance.now();
  // Of those that are sealed, some still store their manifest.
  const coming = [...jobs.values()].some((r) => !r.gathered && r.wanted === "run" && ["queued", "preparing", "transferring", "publishing"].includes(r.job.state));
  clearTimeout(gatherTimer);
  if (coming && ready.length < TOGETHER && performance.now() - gatheredAt < GATHER) {
    gatherTimer = self.setTimeout(gatherReady, 100);
    return;
  }
  gatheredAt = 0;
  const group = ready.splice(0, TOGETHER).filter((x) => {
    try {
      check(x.r);
      return true;
    } catch (e) {
      x.failed(e);
      return false;
    }
  });
  if (group.length) {
    try {
      const { uploads: list } = core.call({ op: "uploadFinishMany", uploads: group.map(({ r }) => ({ upload: r.upload!, collision: r.collision })) });
      group.forEach((x, i) => (list[i].ok ? x.done(list[i].ok) : x.failed(new Error(list[i].error))));
    } catch (e) {
      for (const x of group) x.failed(e);
    }
  }
  gatherReady();
}

async function runUpload(r: Running) {
  try {
    for (let silences = 0; ; ) {
      await gate(r);
      if (r.job.state !== "queued") report(r, "queued", "");
      try {
        if (!r.sealed) {
          if (!(await uploads.take(r.abort.signal))) continue;
          try {
            await transfer(r);
            r.sealed = true;
          } finally {
            uploads.give();
          }
        }
        const f = await publish(r);
        post({ t: "saved", job: r.job.id, data: null });
        report(r, "complete", "");
        jobs.delete(r.job.id);
        post({ t: "changed" });
        if (f.media && f.id) {
          await drawings.take(new AbortController().signal);
          await previews(r.file, f.id, f.version, f.media).catch(() => {}).finally(() => drawings.give());
        }
        return;
      } catch (e) {
        if (e instanceof Paused) continue;
        if (!away(e) || r.wanted !== "run") throw e;
      }
      // The upload goes on by itself when the service is back.
      const wait = Math.min(60_000, 5000 * 2 ** Math.min(silences++, 4));
      report(r, "waitingForNetwork", "The service did not answer. The upload goes on when it does.");
      await Promise.race([pauseOr(wait, r.abort.signal), new Promise<void>((w) => r.wake.push(w))]);
    }
  } catch (e) {
    if (e instanceof Stopped || r.wanted === "cancel") {
      if (r.upload) {
        try {
          core.call({ op: "uploadCancel", upload: r.upload });
        } catch {
          // The session expires at the service by itself.
        }
      }
      post({ t: "saved", job: r.job.id, data: null });
      jobs.delete(r.job.id);
      report(r, "canceled", "Nothing was published.");
      return;
    }
    const m = (e as Error).message ?? String(e);
    r.job.error = m;
    if (/name collision/.test(m)) report(r, "blocked", "A file with this name exists now.");
    else if (/source changed/.test(m)) report(r, "blocked", m.replace(/^.*source changed/, "Source changed"));
    else if (/quotaExceeded/.test(m)) report(r, "blocked", "The vault's quota is full.");
    else if ((e instanceof Refused && e.status === 401) || /account session/.test(m)) report(r, "blocked", "The account session ended; sign in again.");
    else report(r, "failed", m);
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

async function readSegment(item: string, version: string, index: number, signal?: AbortSignal, copy = false, fresh = false) {
  const key = `${copy ? "copy/" : ""}${version}/${index}`;
  const hit = !fresh && cache.get(key);
  if (hit) {
    remember(key, hit);
    return hit;
  }
  for (let attempt = 0; ; attempt++) {
    try {
      const s = core.call({ op: copy ? "pieceRequest" : "segmentRequest", id: item, version, index });
      const object = await exchange(s, null, signal);
      const data = opened({ op: copy ? "pieceOpen" : "segmentOpen", id: item, version, index }, object);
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
    const c = await kept;
    for (const role of Object.keys(ROLES)) await c?.delete(`/sealed/${version}/${role}`);
    post({ t: "previews", version });
  }).catch(() => {});
}

async function sidecar(item: string, version: string, role: string, signal: AbortSignal) {
  const name = `/sealed/${version}/${role}`;
  const c = await kept;
  const have = await c?.match(name).catch(() => undefined);
  if (have) {
    const r = core.callWith({ op: "sidecarOpen", id: item, version, role }, new Uint8Array(await have.arrayBuffer()));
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
  const r = core.callWith({ op: "sidecarOpen", id: item, version, role }, list);
  // A pending preview is asked for again next time.
  if (r.ok.state === "ready") void keep(name, list).catch(() => {});
  if (r.ok.again) remake(item, version);
  return r;
}

/** Asks for the head beside the core, which works only when it moved. */
async function refresh() {
  const head = await control(core.call({ op: "headRequest" }));
  const { ok } = core.callWith({ op: "headSame" }, head);
  return ok.same ? { head: ok.head, changed: false } : core.call({ op: "refresh" });
}

async function pairings() {
  const answer = await control(core.call({ op: "pairingsRequest" }));
  return core.callWith({ op: "pairingsOpen" }, answer).ok;
}

async function coverage() {
  const answer = await control(core.call({ op: "coverageRequest" }));
  return JSON.parse(new TextDecoder().decode(answer));
}

/** The plan of the streaming copy of a video, when there is one. */
async function copyPlan(item: string, version: string, signal: AbortSignal) {
  const list = await exchange(core.call({ op: "sidecarsRequest", id: item, version, role: "proxy" }), null, signal);
  return { ok: core.callWith({ op: "proxyPlan", id: item, version }, list).ok };
}

/** Reads the whole version back from the storage and compares its whole-file digest. */
async function verify(item: string, version: string) {
  const plan = core.call({ op: "readPlan", id: item, version });
  const digest = core.call({ op: "verifyStart" }).verify;
  for (let i = 0; i < plan.segments.length; i++) {
    const bytes = await readSegment(item, version, i, undefined, false, true);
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
        segmentBytes: 1,
        next: 0,
        confirmed: new Set(),
        wanted: "run",
        unsent: new Map(),
        wake: [],
        abort: new AbortController(),
        started: 0,
        moved: 0,
        sealed: false,
        gathered: false,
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
      if (m.t === "resume" && m.collision) r.collision = m.collision;
      if (m.t !== "resume") halt(r);
      if (m.t === "pause" && !stuck && r.job.state !== "publishing") paused(r);
      for (const w of r.wake.splice(0)) w();
      if (stuck && m.t !== "pause") {
        // The core hashes the file once in order, so a stuck upload starts
        // again from its saved state and keeps every receipt.
        if (!r.sealed && m.t === "resume") {
          r.upload = undefined;
          r.next = 0;
          r.confirmed.clear();
          r.unsent.clear();
          r.job.done = 0;
        }
        void runUpload(r);
      }
      return;
    }
    case "nudge":
      for (const r of jobs.values()) if (r.job.state === "waitingForNetwork") for (const w of r.wake.splice(0)) w();
      return;
    case "limit":
      limit = m.bytesPerSecond;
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

loading.then(
  () => post({ t: "ready" }),
  () => post({ t: "dead" }),
);
