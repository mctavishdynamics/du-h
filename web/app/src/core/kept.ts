// What this browser keeps of the vault for its next unlock: the bytes that
// the core gives with `keepVault`, sealed for this device. They save work and
// prove nothing; without them the next unlock reads everything. They lie in
// a database of their own, so that a page of an earlier version, which may
// be open in another tab, still opens the one with the keys.

import { named } from "./place";

/** Apart for each shared folder. */
const NAME = named("drive-kept");
const STORE = "chunks";

/** Which bytes are there. The chunks have the numbers from 0 on. */
export interface Meta {
  vaultId: string;
  /** The page that wrote the first chunk: only what follows it may be added. */
  writer: string;
  chunks: number;
  /** The revision that they end with, for other tabs. */
  head: number;
}

async function run<T>(mode: IDBTransactionMode, f: (s: IDBObjectStore, done: (v: T) => void) => void): Promise<T> {
  const db = await new Promise<IDBDatabase>((resolve, reject) => {
    const r = indexedDB.open(NAME, 1);
    r.onupgradeneeded = () => r.result.createObjectStore(STORE);
    r.onsuccess = () => resolve(r.result);
    r.onerror = () => reject(r.error);
  });
  try {
    return await new Promise<T>((resolve, reject) => {
      const tx = db.transaction(STORE, mode);
      let value: T;
      tx.oncomplete = () => resolve(value);
      tx.onerror = tx.onabort = () => reject(tx.error);
      f(tx.objectStore(STORE), (v) => (value = v));
    });
  } finally {
    db.close();
  }
}

/** One tab of this browser at a time. */
export const alone = <T>(f: () => Promise<T>): Promise<T> => (navigator.locks ? navigator.locks.request(NAME, f) : f()) as Promise<T>;

export const meta = () =>
  run<Meta | undefined>("readonly", (s, done) => {
    const r = s.get("meta");
    r.onsuccess = () => done(r.result);
  });

/** All of it, or nothing when it does not belong together. */
export const read = (vaultId: string) =>
  run<{ meta: Meta; chunks: Uint8Array[] } | null>("readonly", (s, done) => {
    const m = s.get("meta");
    const c = s.getAll(IDBKeyRange.lowerBound(0));
    // The key "meta" sorts after every number, so it comes last.
    c.onsuccess = () => {
      const chunks = c.result.slice(0, -1);
      const whole = m.result?.vaultId === vaultId && m.result.chunks === chunks.length && chunks.every((x) => x instanceof Uint8Array);
      done(whole ? { meta: m.result, chunks } : null);
    };
  });

/** Writes the next chunk, or the first of a new row of them. */
export const write = (m: Meta, bytes: Uint8Array) =>
  run<void>("readwrite", (s) => {
    if (m.chunks === 1) s.clear();
    s.put(bytes, m.chunks - 1);
    s.put(m, "meta");
  });

/** Deletes what every vault of this browser kept, at the end of a session. */
export async function clearAll() {
  await clear();
  for (const d of (await indexedDB.databases?.()) ?? []) if (d.name?.startsWith("drive-kept-")) indexedDB.deleteDatabase(d.name);
}

/** Deletes it all. A browser that never kept any gets no database. */
export async function clear() {
  const all = await indexedDB.databases?.();
  if (all && !all.some((d) => d.name === NAME)) return;
  await run<void>("readwrite", (s) => void s.clear());
}
