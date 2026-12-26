// Verified streams for the player and for downloads, through the service
// worker of this origin.

import type { Core } from "./client";
import type { Copy } from "./types";
import { Archive, type Item } from "./zip";

export interface Plan {
  name: string;
  size: number;
  contentType: string;
  version: string;
  segments: number[];
  /** Of a streaming copy. */
  width?: number;
  height?: number;
}

interface Stream {
  plan: Plan;
  download: boolean;
  /** Only from the beginning to the end, and once. */
  whole?: boolean;
  part(index: number): Promise<Uint8Array>;
  /** After the last part: throws when the whole is not what it should be. */
  check?(): Promise<void>;
  onPart?(index: number, bytes: number): void;
  onEnd?(error?: string): void;
}

const streams = new Map<string, Stream>();
// The browser ends a service worker that hears nothing for a while, and
// with it the answers that it still sends.
setInterval(() => streams.size && navigator.serviceWorker?.controller?.postMessage("alive"), 10_000);

let ready: Promise<boolean> | null = null;

/** Whether the service worker answers for this page. A failure is not
 *  remembered: the next download or player tries again. */
export function register(): Promise<boolean> {
  ready ??= control().then((ok) => {
    if (!ok) ready = null;
    return ok;
  });
  return ready;
}

/** The largest file that is put together in memory. */
const IN_MEMORY = 256 << 20;

const control = async () => {
  if (!("serviceWorker" in navigator)) return false;
  try {
    await navigator.serviceWorker.register("/sw.js");
    const { active } = await navigator.serviceWorker.ready;
    // After a forced reload the worker leaves the page alone until it is
    // asked to take it.
    if (!navigator.serviceWorker.controller) active?.postMessage("claim");
    if (!navigator.serviceWorker.controller)
      await Promise.race([
        new Promise((r) => navigator.serviceWorker.addEventListener("controllerchange", r, { once: true })),
        new Promise((r) => setTimeout(r, 3000)),
      ]);
    return !!navigator.serviceWorker.controller;
  } catch {
    return false;
  }
};

navigator.serviceWorker?.addEventListener("message", async (e) => {
  const { t, token, index } = e.data ?? {};
  const port = e.ports[0];
  const s = streams.get(token);
  if (!port) return;
  if (!s) return port.postMessage({ error: "no such stream" });
  // A part of a large file takes long on a slow connection.
  const reading = setInterval(() => port.postMessage({ wait: true }), 10_000);
  try {
    if (t === "stream") {
      port.postMessage({ ...s.plan, download: s.download, whole: s.whole });
    } else if (t === "part") {
      const bytes = await s.part(index);
      s.onPart?.(index, bytes.length);
      port.postMessage({ bytes }, [bytes.buffer]);
    } else if (t === "end") {
      streams.delete(token);
      await s.check?.();
      s.onEnd?.();
      port.postMessage({});
    } else if (t === "gone") {
      if (s.download) {
        streams.delete(token);
        s.onEnd?.("The browser stopped the download.");
      }
      port.postMessage({});
    }
  } catch (err) {
    const message = (err as Error).message;
    s.onEnd?.(message);
    port.postMessage({ error: message });
  } finally {
    clearInterval(reading);
  }
});

const token = () => [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, "0")).join("");

/** Reads any range of a file out of its verified parts, and keeps the last
 *  few of them. */
export function ranges(lengths: number[], part: (index: number) => Promise<Uint8Array>) {
  const starts = [0];
  for (const n of lengths) starts.push(starts.at(-1)! + n);
  const kept = new Map<number, Promise<Uint8Array>>();
  const get = (i: number) => {
    let p = kept.get(i);
    kept.delete(i);
    if (!p) {
      p = part(i);
      // A part that failed is asked for again.
      p.catch(() => kept.get(i) === p && kept.delete(i));
    }
    kept.set(i, p);
    for (const old of kept.keys()) if (kept.size > 4) kept.delete(old);
    return p;
  };
  return {
    size: starts.at(-1)!,
    async read(from: number, to: number) {
      const out = new Uint8Array(to - from);
      let i = starts.findIndex((s, k) => s <= from && from < starts[k + 1]);
      for (; i >= 0 && i < lengths.length && starts[i] < to; i++) {
        const bytes = await get(i);
        const at = Math.max(from, starts[i]);
        out.set(bytes.subarray(at - starts[i], Math.min(to, starts[i + 1]) - starts[i]), at - from);
        // Who read on to here reads on.
        if (i + 1 < lengths.length && to > starts[i] + lengths[i] / 2) void get(i + 1).catch(() => {});
      }
      return out;
    },
  };
}

/** What a person wants to play: the streaming copy, the one for a slow
 *  connection, or the original. */
export type Wanted = "copy" | "low" | "original";

/** Which smaller copies of a video there are. */
export async function copies(core: Core, item: string, version: string) {
  const ask = (copy: Copy) => core.copyPlan(item, version, copy).catch(() => ({ state: "pending" }));
  const [usual, low] = await Promise.all([ask("proxy"), ask("proxy-low")]);
  const has = { copy: usual.state === "ready", low: low.state === "ready", original: true,
    /** The original is as small as the copy would be. */
    fine: usual.state === "original", small: low.state === "original" };
  return { usual, low, has };
}

/**
 * An address that a media element of this page can play and seek. Without
 * the copy that is wanted, the next larger form plays.
 */
export async function playable(core: Core, item: string, version: string, wanted: Wanted) {
  if (!(await register())) return null;
  const { usual, low, has } = await copies(core, item, version);
  // A video that needs no copy, not even for a slow connection, plays itself.
  const playing: Wanted = wanted === "low" && has.low ? "low"
    : wanted !== "original" && has.copy && !(wanted === "low" && low.state === "original") ? "copy" : "original";
  const copy: Copy | undefined = playing === "low" ? "proxy-low" : playing === "copy" ? "proxy" : undefined;
  const plan: Plan = playing === "low" ? low : playing === "copy" ? usual : await core.call("readPlan", { id: item, version });
  const id = token();
  const part = (i: number) => core.segment(item, plan.version, i, copy);
  streams.set(id, { plan, download: false, part });
  // The browser ends the reads of a player a moment after it is gone.
  const release = () => void setTimeout(() => streams.delete(id), 5000);
  return { url: `/_stream/${id}/media`, plan, playing, has, release, bytes: () => ranges(plan.segments, part) };
}

/** Hands a stream to the browser's own download list, or puts a small one
 *  together in memory when the service worker does not answer. */
async function deliver(s: Stream) {
  const a = document.createElement("a");
  a.download = s.plan.name;
  if (await register()) {
    const id = token();
    streams.set(id, s);
    a.href = `/_stream/${id}/${encodeURIComponent(s.plan.name)}`;
    a.click();
    return;
  }
  if (s.plan.size > IN_MEMORY) throw new Error("this page cannot stream a download of this size; reload it and try again");
  const parts: BlobPart[] = [];
  for (let i = 0; i < s.plan.segments.length; i++) {
    const bytes = await s.part(i);
    parts.push(bytes as BlobPart);
    s.onPart?.(i, bytes.length);
  }
  await s.check?.();
  a.href = URL.createObjectURL(new Blob(parts, { type: "application/octet-stream" }));
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 60_000);
  s.onEnd?.();
}

type Reports = { onPlan: (p: Plan) => void; onPart: NonNullable<Stream["onPart"]>; onEnd: NonNullable<Stream["onEnd"]> };
const DIFFERS = "does not match its whole-file digest";

/** Starts the download of one file. */
export async function download(core: Core, item: string, version: string | undefined, to: Reports) {
  const plan: Plan = await core.call("readPlan", { id: item, version });
  to.onPlan(plan);
  const { verify } = await core.call("verifyStart");
  let next = 0;
  await deliver({
    ...to, plan, download: true,
    part: (i) => core.segment(item, plan.version, i, undefined, undefined, i === next ? (next++, verify) : undefined),
    check: async () => {
      if (!(await core.checked(item, plan.version, verify)).matches) throw new Error(`the file ${DIFFERS}`);
    },
  });
}

/** Parts that are fetched while an earlier one is written. */
const AHEAD = 6;
const AHEAD_BYTES = 40 << 20;

/** Starts the download of folders, or of several items, as one archive. */
export async function downloadAll(core: Core, ids: string[], name: string, to: Reports) {
  const { entries } = await core.call<{ entries: Item[] }>("treePlan", { ids });
  const bad = entries.find((e) => e.error);
  if (bad) throw new Error(`${bad.path} cannot be read: ${bad.error}`);
  const zip = new Archive(entries);
  const plan: Plan = { name, size: zip.size, contentType: "application/zip", version: "", segments: zip.lengths() };
  to.onPlan(plan);
  let next = 0;
  let verify = 0;
  await deliver({
    ...to, plan, download: true, whole: true,
    async part(i) {
      if (i !== next) throw new Error("the browser asked for a part out of order");
      next++;
      const p = zip.pieces[i];
      if (p.t === "bytes") return i === zip.pieces.length - 1 ? zip.directory() : p.bytes.slice();
      const { id, version, path } = p.item as Required<Item>;
      if (p.t === "part") {
        for (let k = i + 1, n = 0, bytes = 0; k < zip.pieces.length && n < AHEAD; k++) {
          const q = zip.pieces[k];
          if (q.t !== "part") continue;
          if ((bytes += q.length) > AHEAD_BYTES) break;
          core.post({ t: "ahead", item: q.item.id!, version: q.item.version!, index: q.index });
          n++;
        }
        if (!p.index) ({ verify } = await core.call("verifyStart"));
        return core.segment(id, version, p.index, undefined, undefined, verify);
      }
      // An empty file has no part.
      if (!p.item.segments?.length) ({ verify } = await core.call("verifyStart"));
      const { matches, crc } = await core.checked(id, version, verify);
      if (!matches) throw new Error(`${path} ${DIFFERS}`);
      return zip.tail(p.item, crc);
    },
  });
}
