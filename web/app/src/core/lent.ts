// A video or a song that the server converts while a person plays it. The worker
// lends the key of the version and opens the pieces; this page plays them.

import type { Core } from "./client";
import type { Tape } from "./repack";
import type { Signed } from "./fault";

/** The lines of a video, or the kbit/s of a song. */
export type Lines = 720 | 360 | 128;

export const SONG = 128;

/** Whether the server has a converter. An offline page offers none. */
export const convertible = (core: Core): Promise<boolean> => core.convertible().catch(() => false);

let runs = 0;

/** Lends one version to the server. What comes back plays as any other tape. */
export async function lend(core: Core, item: string, version: string, lines: Lines) {
  const facts = await core.lend(item, version, lines === SONG ? 0 : lines);
  let back: Signed | undefined = facts.back;
  // The page may be on its way out, and a locked worker signs nothing, so the
  // signed request lies ready.
  const close = () => {
    const now = back;
    back = undefined;
    removeEventListener("pagehide", close);
    if (!now) return;
    void fetch(now.url, { method: now.method, headers: now.headers, keepalive: true, credentials: "same-origin", redirect: "error" }).catch(() => {});
  };
  addEventListener("pagehide", close);
  const tape: Tape = {
    seconds: facts.seconds, type: facts.type, close,
    fresh: true, strange: false, pictures: lines === SONG ? "none" : "made", sound: "made",
    async *run(at) {
      const run = ++runs;
      for (let piece = 0; back; piece++) {
        const r = await core.converted(run, piece, Math.round(at * 1000));
        if (back) back = r.back;
        if (!r.data) return;
        yield r.data as Uint8Array<ArrayBuffer>;
      }
    },
  };
  return { tape, width: facts.width, height: facts.height };
}
