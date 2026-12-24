// What this browser keeps: the device state, sealed with the unlock
// passphrase, the mark of the last verified head, and uploads that a
// reload interrupted. All of it is encrypted; none of it is the only copy
// of a key.

const NAME = "drive";

export interface Device {
  vaultId: string;
  /** Which device it is; records of earlier versions do not say. */
  deviceId?: string;
  label: string;
  /** Base64 of the state sealed with the passphrase. */
  state: string;
  mark?: Uint8Array;
  /** The number of the revision in the mark, which the service knows too. */
  head?: number;
  /** The recovery kit until it is tested, sealed with the device keys. */
  kit?: string;
}

/** An upload that is not complete, as this browser keeps it. */
export interface SavedUpload {
  job: string;
  vaultId: string;
  /** The page that runs it, by its lock. */
  page?: string;
  /** Its name, folder, size and time, sealed for this device. */
  note?: string;
  /** The receipts so far, sealed; none before the first segment. */
  data?: Uint8Array;
  /** Records of earlier versions have these instead of a note. */
  size?: number;
  mtimeMs?: number;
}

function open(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const r = indexedDB.open(NAME, 1);
    r.onupgradeneeded = () => {
      r.result.createObjectStore("device");
      r.result.createObjectStore("uploads", { keyPath: "job" });
    };
    r.onsuccess = () => resolve(r.result);
    r.onerror = () => reject(r.error ?? new Error("the browser refuses storage"));
  });
}

async function run<T>(
  store: string,
  mode: IDBTransactionMode,
  f: (s: IDBObjectStore) => IDBRequest<T>,
): Promise<T> {
  const db = await open();
  try {
    return await new Promise((resolve, reject) => {
      const tx = db.transaction(store, mode);
      const r = f(tx.objectStore(store));
      tx.oncomplete = () => resolve(r.result);
      tx.onerror = tx.onabort = () => reject(tx.error ?? new Error("the browser refuses storage"));
    });
  } finally {
    db.close();
  }
}

/** Writes run one after the other, so that none undoes a later one. */
let last: Promise<unknown> = Promise.resolve();
function inOrder<T>(f: () => Promise<T>): Promise<T> {
  const mine = last.then(f, f);
  last = mine.catch(() => {});
  return mine;
}

/** Reads a record and writes it changed, in one transaction. */
const change = <T>(store: string, key: string, f: (old: T) => T, own: boolean) =>
  run(store, "readwrite", (s) => {
    const r = s.get(key);
    r.onsuccess = () => {
      if (r.result) s.put(f(r.result), ...(own ? [] : [key]));
    };
    return r;
  });

export const device = {
  get: () => run<Device | undefined>("device", "readonly", (s) => s.get("current")),
  put: (d: Device) => inOrder(() => run("device", "readwrite", (s) => s.put(d, "current"))),
  /** Changes these fields and leaves the others, such as the sealed state,
   *  as another change wrote them. */
  update: (fields: Partial<Device>) =>
    inOrder(() => change<Device>("device", "current", (d) => ({ ...d, ...fields }), false)),
  /** The same with the mark of revision `head`. Another tab of this browser
   *  may have written a later one, which stays. */
  raise: (head: number, { mark, ...fields }: Partial<Device>) =>
    inOrder(() => change<Device>("device", "current", (d) => ({ ...d, ...fields, ...((d.head ?? 0) > head ? {} : { mark, head }) }), false)),
  /** Deletes the device and everything that only it could read. */
  forget: () =>
    inOrder(async () => {
      await run("uploads", "readwrite", (s) => s.clear());
      await run("device", "readwrite", (s) => s.clear());
    }),
};

export const savedUploads = {
  /** Those that no open page of this browser runs. */
  async list() {
    const all = await inOrder(() => run<SavedUpload[]>("uploads", "readonly", (s) => s.getAll()));
    const held = new Set((await navigator.locks?.query())?.held?.map((l) => l.name));
    return all.filter((u) => !u.page || u.page === page || !held.has(u.page));
  },
  add: (list: SavedUpload[]) =>
    inOrder(() =>
      run("uploads", "readwrite", (s) => {
        for (const u of list) s.put({ ...u, page });
        return s.count();
      }),
    ),
  /** Keeps new receipts of an upload that is still listed. */
  progress: (job: string, data: Uint8Array) =>
    inOrder(() => change<SavedUpload>("uploads", job, (u) => ({ ...u, data, page }), true)),
  remove: (jobs: string[]) =>
    inOrder(() =>
      run("uploads", "readwrite", (s) => {
        for (const j of jobs) s.delete(j);
        return s.count();
      }),
    ),
};

/** This page holds a lock with this name for as long as it is open. */
const page = `page-${crypto.randomUUID()}`;
void navigator.locks?.request(page, () => new Promise(() => {}));

/** Asks the browser to keep the keys when space is short; false when it
 *  refuses. A browser may ask the person first, which takes its time. */
export async function persist(): Promise<boolean> {
  const s = navigator.storage;
  if (!s?.persist) return false;
  return (await s.persisted()) || (await s.persist());
}
