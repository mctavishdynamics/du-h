// Verified streams for the player and for downloads, through the service
// worker of this origin.

import type { Core } from "./client";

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
  core: Core;
  item: string;
  plan: Plan;
  download: boolean;
  /** The parts are pieces of the streaming copy. */
  copy?: boolean;
  verify?: number;
  next: number;
  onPart?(index: number, bytes: number): void;
  onEnd?(error?: string): void;
}

const streams = new Map<string, Stream>();
let ready: Promise<boolean> | null = null;

export function register(): Promise<boolean> {
  ready ??= (async () => {
    if (!("serviceWorker" in navigator)) return false;
    try {
      await navigator.serviceWorker.register("/sw.js");
      await navigator.serviceWorker.ready;
      if (!navigator.serviceWorker.controller)
        await Promise.race([
          new Promise((r) => navigator.serviceWorker.addEventListener("controllerchange", r, { once: true })),
          new Promise((r) => setTimeout(r, 3000)),
        ]);
      return !!navigator.serviceWorker.controller;
    } catch {
      return false;
    }
  })();
  return ready;
}

navigator.serviceWorker?.addEventListener("message", async (e) => {
  const { t, token, index } = e.data ?? {};
  const port = e.ports[0];
  const s = streams.get(token);
  if (!port) return;
  if (!s) return port.postMessage({ error: "no such stream" });
  try {
    if (t === "stream") {
      port.postMessage({ ...s.plan, download: s.download });
    } else if (t === "part") {
      const bytes = await s.core.segment(s.item, s.plan.version, index, s.copy);
      if (s.download && index === s.next) {
        await s.core.callWith("verifyUpdate", { verify: s.verify }, bytes);
        s.next++;
      }
      s.onPart?.(index, bytes.length);
      port.postMessage({ bytes }, [bytes.buffer]);
    } else if (t === "end") {
      const r = await s.core.call("verifyFinish", {
        verify: s.verify,
        id: s.item,
        version: s.plan.version,
      });
      streams.delete(token);
      if (!r.matches) throw new Error("the file does not match its whole-file digest");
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
  }
});

const token = () => [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, "0")).join("");

/**
 * An address that a media element of this page can play and seek: the
 * smaller streaming copy when there is one, unless the original is wanted.
 */
export async function playable(core: Core, item: string, version: string, original: boolean) {
  if (!(await register())) return null;
  const found = await core.copyPlan(item, version).catch(() => ({ state: "pending" }));
  const has = found.state === "ready";
  const copy = has && !original;
  const plan: Plan = copy ? found : await core.call("readPlan", { id: item, version });
  const id = token();
  streams.set(id, { core, item, plan, copy, download: false, next: 0 });
  // The browser ends the reads of a player a moment after it is gone.
  const release = () => void setTimeout(() => streams.delete(id), 5000);
  return { url: `/_stream/${id}/media`, plan, copy, has, release };
}

/** Starts a download that streams to the browser's own download list. */
export async function download(
  core: Core,
  item: string,
  version: string | undefined,
  onPart: Stream["onPart"],
  onEnd: NonNullable<Stream["onEnd"]>,
): Promise<Plan> {
  const plan: Plan = await core.call("readPlan", { id: item, version });
  const verify = (await core.call("verifyStart")).verify as number;
  const a = document.createElement("a");
  a.download = plan.name;
  if (await register()) {
    const id = token();
    streams.set(id, { core, item, plan, download: true, verify, next: 0, onPart, onEnd });
    a.href = `/_stream/${id}/${encodeURIComponent(plan.name)}`;
    a.click();
    return plan;
  }
  // Without a service worker the file is assembled in memory first.
  const parts: BlobPart[] = [];
  for (let i = 0; i < plan.segments.length; i++) {
    const bytes = await core.segment(item, plan.version, i);
    await core.callWith("verifyUpdate", { verify }, bytes);
    parts.push(bytes as BlobPart);
    onPart?.(i, bytes.length);
  }
  const r = await core.call("verifyFinish", { verify, id: item, version: plan.version });
  if (!r.matches) {
    onEnd("the file does not match its whole-file digest");
    return plan;
  }
  a.href = URL.createObjectURL(new Blob(parts, { type: "application/octet-stream" }));
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 60_000);
  onEnd();
  return plan;
}
