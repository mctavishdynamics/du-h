// Wording: absolute times with relative hints, and binary units.

import { codeOf, worded } from "../core/fault.ts";

/** What a search says of the content that it does not know yet. */
export function unindexed(c: { covered: number; indexed: number } | undefined) {
  return !c || c.indexed >= c.covered ? "" : `; the content of ${c.indexed} of ${c.covered} files is indexed`;
}

export function size(n: number | undefined): string {
  if (n === undefined) return "";
  if (n < 1024) return `${n} B`;
  const units = ["KiB", "MiB", "GiB", "TiB"];
  let v = n / 1024;
  let u = 0;
  // 1023.9 is not shown as 1024 of the smaller unit.
  while (v >= 1023.5 && u < units.length - 1) {
    v /= 1024;
    u++;
  }
  return `${v >= 100 ? Math.round(v) : v.toFixed(1)} ${units[u]}`;
}

const full = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
const relative = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });

export function time(ms: number | undefined): string {
  return ms ? full.format(ms) : "";
}

export function ago(ms: number): string {
  const s = (ms - Date.now()) / 1000;
  for (const [unit, n] of [["day", 86400], ["hour", 3600], ["minute", 60]] as const)
    if (Math.abs(s) >= n) return relative.format(Math.round(s / n), unit);
  return "just now";
}

export function when(ms: number | undefined): string {
  return ms ? `${time(ms)} (${ago(ms)})` : "never";
}

/** When a version was written. One that came from an old vault has its time
 *  there, and says so. */
export function written(v: { at: number; revision: number; device: string; imported?: { at: number; revision: number } }): { at: string; from: string } {
  return v.imported
    ? { at: when(v.imported.at * 1000), from: `Imported by ${v.device} ${time(v.at * 1000)}, revision ${v.imported.revision} of the old vault` }
    : { at: when(v.at * 1000), from: `Revision ${v.revision} from ${v.device}` };
}

export function left(seconds: number): string {
  if (!isFinite(seconds) || seconds <= 0) return "";
  if (seconds < 90) return `${Math.ceil(seconds)} s left`;
  if (seconds < 5400) return `${Math.round(seconds / 60)} min left`;
  return `${(seconds / 3600).toFixed(1)} h left`;
}

/** A place in a video: 1:05, or 1:02:03. */
export function clock(seconds: number): string {
  const [h, m, s] = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, Math.floor(seconds) % 60];
  const two = (n: number) => String(n).padStart(2, "0");
  return h ? `${h}:${two(m)}:${two(s)}` : `${m}:${two(s)}`;
}

export const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** The message of the core without its technical lead. */
export function plain(e: unknown): string {
  const m = (e as Error)?.message ?? String(e);
  const known = worded(codeOf(e));
  if (known) return known;
  return m.replace(/^the service(?: refused)?: (?:\w+: )?/, "").replace(/\.$/, "").replace(/^\w/, (c) => c.toUpperCase());
}

/** Gives a text to the browser as a download. */
export function save(name: string, text: string) {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(new Blob([text], { type: "text/plain" }));
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 60_000);
}
