// The queue of uploads: which ones run, wait, pause and end. It needs no
// browser: the worker gives it the core and the way to send, and
// test/unit does the same with stand-ins.

import type { Collision, FromWorker, Job, Seen } from "./types";
import { away, codeOf, NEEDS_YOU, pause, Refused, transient, worded, type Signed } from "./fault.ts";

export interface Around {
  core: {
    call(req: Record<string, unknown>): any;
    callWith(req: Record<string, unknown>, input?: Uint8Array): { ok: any; data: Uint8Array };
  };
  post(m: FromWorker): void;
  exchange(s: Signed, body: Uint8Array | null, signal?: AbortSignal): Promise<Uint8Array>;
  /** Makes the previews that this browser can make. */
  previews(file: Blob, item: string, version: string, media: string | null): Promise<void>;
}
let core: Around["core"];
let post: Around["post"];
let exchange: Around["exchange"];
let previews: Around["previews"];
export function begin(a: Around) {
  ({ core, post, exchange, previews } = a);
}

/** The owner canceled the upload. */
class Stopped extends Error {}
/** The owner paused it; it gives its places back and waits. */
class Paused extends Error {}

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
export class Slots {
  private waiting: (() => void)[] = [];
  private free: number;
  constructor(free: number) {
    this.free = free;
  }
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
  seen: Seen;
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
  /** The service may have its revision, so nothing takes it back. */
  accepted: boolean;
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
  r.job.publishing = true;
  if (!r.accepted) report(r, "publishing", "Saving recovery record");
  // Let the page paint before the core blocks.
  await pause(0);
  core.call({ op: "uploadManifest", upload: r.upload!, folder: r.folder || undefined });
  const f = await new Promise<Finished>((done, failed) => {
    r.gathered = true;
    ready.push({ r, done, failed });
    gatherReady();
  }).finally(() => (r.gathered = false));
  r.job.item = f.id;
  r.job.revision = f.revision;
  r.job.version = f.version;
  r.job.publishing = false;
  r.job.conflict = f.conflict ?? undefined;
  return f;
}

// -- small files together: one signed revision for what is ready ---------------------

interface Finished {
  id: string;
  version: string;
  media: string | null;
  content?: boolean;
  revision?: number;
  conflict?: string | null;
}
const ready: { r: Running; done: (f: Finished) => void; failed: (e: unknown) => void }[] = [];
/** The most files of one revision, and how long the first of them waits for
 *  others that are on their way. */
const TOGETHER = 50;
const GATHER = 3000;
let gatheredAt = 0;
let gatherTimer: ReturnType<typeof setTimeout> | undefined;

function gatherReady() {
  if (!ready.length) return;
  if (!gatheredAt) gatheredAt = performance.now();
  // Of those that are sealed, some still store their manifest.
  const coming = [...jobs.values()].some((r) => !r.gathered && r.wanted === "run" && ["queued", "preparing", "transferring", "publishing"].includes(r.job.state));
  clearTimeout(gatherTimer);
  if (coming && ready.length < TOGETHER && performance.now() - gatheredAt < GATHER) {
    gatherTimer = setTimeout(gatherReady, 100);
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
      const { uploads: list } = core.call({ op: "uploadFinishMany", uploads: group.map(({ r }) => ({ upload: r.upload!, collision: r.collision, folder: r.folder || undefined, ...r.seen })) });
      group.forEach((x, i) => (list[i].ok ? x.done(list[i].ok) : x.failed(new Error(list[i].error))));
    } catch (e) {
      for (const x of group) x.failed(e);
    }
  }
  gatherReady();
}

const STORING = /Saving recovery record/;

/** The folder of an upload is in the trash or deleted for good. */
const GONE = /missing destination|the item is no longer in the vault/;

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
        report(r, "complete", f.conflict ? `Another device changed this file too. Yours is beside it as ${f.conflict}.` : "");
        jobs.delete(r.job.id);
        post({ t: "changed" });
        if ((f.media || f.content) && f.id) {
          await drawings.take(new AbortController().signal);
          await previews(r.file, f.id, f.version, f.media).catch(() => {}).finally(() => drawings.give());
        }
        return;
      } catch (e) {
        if (e instanceof Paused) continue;
        // The service has it and stores it as soon as it can. It is not
        // sent again, and it is not complete before that.
        if (STORING.test((e as Error).message)) {
          r.accepted = true;
          report(r, "publishing", "The service has the file and is still storing it.");
          await pause(2000);
          continue;
        }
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
    else if (GONE.test(m)) report(r, "blocked", "Its folder is no longer there. What was sent is kept.");
    else if (NEEDS_YOU.includes(codeOf(e))) report(r, "blocked", worded(codeOf(e)));
    else if ((e instanceof Refused && e.status === 401) || /account session/.test(m)) report(r, "blocked", "The account session ended; sign in again.");
    else report(r, "failed", m);
  }
}

/** What the page asks of an upload. */
export function add(m: { job: Job; file: File; folder: string; collision: Collision; saved?: Uint8Array; seen?: Seen }) {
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
    unsent: new Map(),
    wake: [],
    abort: new AbortController(),
    started: 0,
    moved: 0,
    sealed: false,
    gathered: false,
    accepted: false,
  };
  jobs.set(m.job.id, r);
  report(r, "queued", "");
  return runUpload(r);
}

export function steer(m: { t: "pause" | "resume" | "cancel"; job: string; collision?: Collision; folder?: string }) {
  const r = jobs.get(m.job);
  if (!r || (r.accepted && r.job.state === "publishing")) return;
  const stuck = r.job.state === "blocked" || r.job.state === "failed";
  r.wanted = m.t === "resume" ? "run" : m.t;
  if (m.collision) {
    // The owner chose for the destination as it is now.
    r.collision = m.collision;
    r.seen = {};
  }
  if (m.folder) r.folder = r.job.folder = m.folder;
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
}

/** The service answers again: what waits for it tries at once. */
export function nudge() {
  for (const r of jobs.values()) if (r.job.state === "waitingForNetwork") for (const w of r.wake.splice(0)) w();
}

export function limitTo(bytesPerSecond: number) {
  limit = bytesPerSecond;
}
