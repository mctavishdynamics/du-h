// Files that the server downloads from the web, and ZIP files of the vault that
// it unzips. The worker asks what is there, starts, and puts what has arrived into the vault, also what another
// device began. What waits for a website goes beside the core.

import { Refused, type Signed } from "./fault.ts";
import type { Fetch } from "./types.ts";
import type { Module } from "../../../drive.mjs";

export interface Around {
  core: Module;
  exchange(s: Signed, body: Uint8Array | null, signal?: AbortSignal, silence?: number): Promise<Uint8Array>;
  /** The vault has new files. */
  saved(told: { name: string; files: number; node: string; folder: string }): void;
}

/** A website may take long, and a list of a ZIP file may need all of it. */
const PATIENCE = 120_000;
/** How often one fails here before a person has to try it again. */
const TRIES = 8;

let core: Module;
let around: Around;
let able: { yes: boolean; unzips: boolean; at: number } | undefined;
const trouble = new Map<string, { times: number; at: number; why: string }>();
let tending = false;

export function begin(a: Around) {
  around = a;
  core = a.core;
}

const parsed = (bytes: Uint8Array) => JSON.parse(new TextDecoder().decode(bytes));

const fetcher = async (): Promise<{ publicKey: string; unzips?: boolean }> =>
  parsed(await around.exchange(core.call({ op: "fetcherRequest" }), null));

/** Does something with the key of the fetcher, and once more when the fetcher
 *  started anew and has another. */
async function withKey<T>(work: (key: string) => Promise<T>): Promise<T> {
  for (let again = true; ; again = false) {
    const { publicKey: key } = await fetcher();
    try {
      return await work(key);
    } catch (e) {
      if (!again || !(e instanceof Refused) || e.code !== "fetcherRestarted") throw e;
    }
  }
}

/** What is at a link, in a ZIP file of the vault that the person lets the
 *  server read, or at what a download that starts again was for. */
export const look = (of: { url: string } | { item: string } | { id: string }) =>
  withKey(async (fetcher) => {
    const { ok, data } = core.callWith({ op: "fetchLook", ...of, fetcher }, new Uint8Array(0));
    const answer = await around.exchange(ok as Signed, data!, undefined, PATIENCE);
    return { look: ok.look, ...core.callWith({ op: "fetchFound", look: ok.look }, answer).ok };
  });

/** Starts what was looked at. `of` names the folder and the choices, or the
 *  download that starts again. */
export const start = (look: number, of: Record<string, unknown>) =>
  withKey(async (fetcher) => {
    const { ok, data } = core.callWith({ op: "fetchStart", look, fetcher, ...of }, new Uint8Array(0));
    return { id: parsed(await around.exchange(ok as Signed, data!)).fetchId as string };
  });

async function replace(f: Fetch) {
  const { look: n } = await look({ id: f.id });
  await start(n, { id: f.id });
}

/** Tries one again that failed. */
export async function again(id: string) {
  const f = (await read()).find((x) => x.id === id);
  if (!f) return;
  trouble.delete(id);
  if (f.due === "finish") return void tend([f]);
  await replace(f);
}

export async function end(id: string) {
  try {
    await around.exchange(core.call({ op: "fetchEndRequest", id }), null);
  } catch (e) {
    // It is over already.
    if (!(e instanceof Refused) || e.status !== 404) throw e;
  }
}

async function read(): Promise<Fetch[]> {
  try {
    const list = await around.exchange(core.call({ op: "fetchesRequest" }), null);
    return core.callWith({ op: "fetchesOpen" }, list).ok.fetches;
  } catch (e) {
    // An older service has none.
    if (e instanceof Refused && e.status === 404) return [];
    throw e;
  }
}

/** The list, and whether the server downloads at all. What is due is done
 *  beside it. */
export async function list(): Promise<{ able: boolean; unzips: boolean; fetches: Fetch[] }> {
  const fetches = await read();
  // One that is missing may be switched on at any time.
  if (!able?.yes || Date.now() - able.at > 600_000) {
    const has = await fetcher().catch((e) => {
      if (e instanceof Refused) return null;
      throw e;
    });
    able = { yes: !!has, unzips: !!has?.unzips, at: Date.now() };
  }
  for (const id of trouble.keys()) if (!fetches.some((f) => f.id === id)) trouble.delete(id);
  void tend(fetches);
  return {
    able: able.yes,
    unzips: able.unzips,
    fetches: fetches.map((f) => {
      const t = trouble.get(f.id);
      return t ? { ...f, trouble: t.why, stuck: t.times >= TRIES } : f;
    }),
  };
}

async function tend(all: Fetch[]) {
  if (tending) return;
  tending = true;
  try {
    for (const f of all) {
      const t = trouble.get(f.id);
      if (!f.due || (t && (t.times >= TRIES || t.at > Date.now()))) continue;
      try {
        if (f.due === "again") await replace(f);
        else await finish(f);
      } catch (e) {
        const times = (t?.times ?? 0) + 1;
        trouble.set(f.id, { times, at: Date.now() + 5000 * 2 ** Math.min(times, 7), why: (e as Error).message });
      }
    }
  } finally {
    tending = false;
  }
}

async function finish(f: Fetch) {
  if (!core.call({ op: "fetchTake", id: f.id }).taken) return;
  for (;;) {
    const { step, told } = core.call({ op: "fetchStep" });
    if (step === "again") return replace(f);
    if (step === "done") return around.saved(told);
    // The other work of the page has its turn.
    await new Promise((r) => setTimeout(r));
  }
}
