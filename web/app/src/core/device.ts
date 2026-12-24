// What this browser keeps: the device state, sealed with the unlock
// passphrase, the mark of the last verified head, and uploads that a
// reload interrupted. All of it is encrypted; none of it is the only copy
// of a key.

const NAME = "drive";

export interface Device {
  vaultId: string;
  label: string;
  /** Base64 of the state sealed with the passphrase. */
  state: string;
  mark?: Uint8Array;
  /** The recovery kit until it is tested, sealed with the device keys. */
  kit?: string;
}

export interface SavedUpload {
  job: string;
  vaultId: string;
  data: Uint8Array;
  size: number;
  mtimeMs: number;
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

export const device = {
  get: () => run<Device | undefined>("device", "readonly", (s) => s.get("current")),
  put: (d: Device) => run("device", "readwrite", (s) => s.put(d, "current")),
  /** Deletes the device and everything that only it could read. */
  async forget() {
    await run("uploads", "readwrite", (s) => s.clear());
    await run("device", "readwrite", (s) => s.clear());
  },
};

export const savedUploads = {
  list: () => run<SavedUpload[]>("uploads", "readonly", (s) => s.getAll()),
  put: (u: SavedUpload) => run("uploads", "readwrite", (s) => s.put(u)),
  remove: (job: string) => run("uploads", "readwrite", (s) => s.delete(job)),
};
