// Reads every file of the vault back that this browser has not checked yet
// (VerificationRun). It runs in this page: a lock, a reload or a closed tab
// ends it, and what it checked before stays known as long as the page is open.

import { batch, createSignal } from "solid-js";
import type { CoreError } from "../core/client";
import { checked, checking, core, expired, fail, key, note, offline, onLock, phase, say, setChecked } from "./store";
import { plain, plural } from "./format";

interface One { id: string; version: string; path: string }
export interface Run {
  over: boolean;
  /** The file that is read now. */
  path: string;
  checked: number;
  all: number;
  /** The connection is lost; the run goes on when it is back. */
  waits: boolean;
  failed: { path: string; why: string }[];
  /** How it ended. */
  end: string;
}

const [run, setRun] = createSignal<Run | null>(null);
export { run };
export const verifying = () => !!run() && !run()!.over;

checking.push(verifying);

let stopper: AbortController | undefined;
const change = (c: Partial<Run>) => setRun((r) => r && { ...r, ...c });
onLock(() => (stopper?.abort(), setRun(null)));

export const stopVerifying = () => stopper?.abort();
/** Takes the message of the end away. */
export const closeRun = () => setRun((r) => (r?.over ? null : r));

const pause = (ms: number, stop: AbortSignal) =>
  new Promise<void>((done) => {
    const end = () => (clearTimeout(t), stop.removeEventListener("abort", end), done());
    const t = setTimeout(end, ms);
    stop.addEventListener("abort", end);
  });

/** Whether a check of this file ended. A stop or a lost connection says
 *  nothing about it. */
async function check(e: One, stop: AbortSignal): Promise<{ why?: string } | null> {
  for (let tries = 0; tries < 3 && !stop.aborted; ) {
    try {
      const r = await core.verify(e.id, e.version, stop);
      return r.matches ? {} : { why: "It does not match the digest of its source" };
    } catch (x) {
      if (stop.aborted) return null;
      const kind = (x as CoreError).kind;
      if (kind === "integrity") return { why: plain(x) };
      note(x);
      if (kind !== "network" && !expired()) return null;
      // Only while the service answers does it count as tried.
      if (!offline() && !expired()) tries++;
      change({ waits: true });
      do await pause(5000, stop);
      while ((offline() || expired()) && !stop.aborted);
      change({ waits: false });
    }
  }
  return null;
}

export async function verifyAll() {
  if (verifying() || phase() !== "open") return;
  const stop = (stopper = new AbortController()).signal;
  setRun({ over: false, path: "", checked: 0, all: 0, waits: false, failed: [], end: "" });
  let list: One[];
  try {
    const { files } = await core.call<{ files: One[] }>("files");
    list = files.filter((e) => !checked[key(e)]);
  } catch (x) {
    if (phase() !== "open" || stop.aborted) return void setRun(null);
    note(x);
    setRun(null);
    return fail(`The check could not begin: ${plain(x)}`);
  }
  if (stop.aborted) return void setRun(null);
  if (!list.length) {
    setRun(null);
    return say("Every file is verified already.");
  }
  change({ all: list.length });
  for (const e of list) {
    change({ path: e.path });
    const r = await check(e, stop);
    if (stop.aborted) break;
    if (!r) continue;
    batch(() => {
      setChecked(key(e), { at: Date.now(), ok: !r.why });
      const now = run()!;
      change({ checked: now.checked + 1, failed: r.why ? [...now.failed, { path: e.path, why: r.why }] : now.failed });
    });
  }
  // A lock took it away.
  const last = run();
  if (!last) return;
  const left = last.all - last.checked;
  const end = [
    `${plural(last.checked, "file")} checked${last.failed.length ? `, ${last.failed.length} did not verify` : last.checked ? ", all intact" : ""}.`,
    left ? (stop.aborted ? `Stopped with ${plural(left, "file")} left.` : `${plural(left, "file")} could not be read and stay unverified.`) : "",
  ].filter(Boolean).join(" ");
  if (last.failed.length) return void change({ over: true, end });
  setRun(null);
  say(end);
}
