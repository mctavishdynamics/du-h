// The page's side of the core worker: requests with answers, transfer
// events, and one worker per unlock.

import type { Collision, FromWorker, Job, Seen, ToWorker } from "./types";

export class CoreError extends Error {
  op = "";
  constructor(
    public kind: string,
    message: string,
  ) {
    super(message);
  }
}

type Waiting = { resolve(v: { ok: any; data?: Uint8Array }): void; reject(e: Error): void };
type Listener = (m: FromWorker) => void;

export class Core {
  private worker = new Worker(new URL("./worker.ts", import.meta.url), { type: "module" });
  private waiting = new Map<number, Waiting>();
  private next = 1;
  private listeners = new Set<Listener>();

  constructor() {
    this.worker.onmessage = (e: MessageEvent<FromWorker>) => {
      const m = e.data;
      if (m.t === "answer") {
        const w = this.waiting.get(m.id);
        this.waiting.delete(m.id);
        if (m.error) w?.reject(new CoreError(m.error.kind, m.error.message));
        else w?.resolve({ ok: m.ok, data: m.data });
      } else for (const l of this.listeners) l(m);
    };
    this.worker.onerror = (e) => {
      for (const w of this.waiting.values())
        w.reject(new CoreError("error", e.message || "the core worker stopped"));
      this.waiting.clear();
    };
  }

  listen(l: Listener) {
    this.listeners.add(l);
    return () => this.listeners.delete(l);
  }

  post(m: ToWorker, transfer: Transferable[] = []) {
    this.worker.postMessage(m, transfer);
  }

  private ask(make: (id: number) => ToWorker, signal?: AbortSignal) {
    const id = this.next++;
    return new Promise<{ ok: any; data?: Uint8Array }>((resolve, reject) => {
      if (signal?.aborted) return reject(new DOMException("aborted", "AbortError"));
      this.waiting.set(id, { resolve, reject });
      signal?.addEventListener("abort", () => {
        if (!this.waiting.delete(id)) return;
        this.post({ t: "abort", id });
        reject(new DOMException("aborted", "AbortError"));
      });
      this.post(make(id));
    });
  }

  /** One request to the client core. */
  async call<T = any>(op: string, params: Record<string, unknown> = {}): Promise<T> {
    try {
      return (await this.ask((id) => ({ t: "call", id, req: { op, ...params } }))).ok;
    } catch (e) {
      // The operation names no file and no key; it says where a refusal
      // comes from.
      if (e instanceof CoreError) e.op = op;
      throw e;
    }
  }

  callWith(op: string, params: Record<string, unknown> = {}, input?: Uint8Array) {
    return this.ask((id) => ({ t: "call", id, req: { op, ...params }, input }));
  }

  segment(item: string, version: string, index: number, copy = false, signal?: AbortSignal) {
    return this.ask((id) => ({ t: "segment", id, item, version, index, copy }), signal).then((r) => r.data!);
  }

  copyPlan(item: string, version: string): Promise<any> {
    return this.ask((id) => ({ t: "copyPlan", id, item, version })).then((r) => r.ok);
  }

  sidecar(item: string, version: string, role: string, signal?: AbortSignal) {
    return this.ask((id) => ({ t: "sidecar", id, item, version, role }), signal);
  }

  verify(item: string, version: string): Promise<{ matches: boolean; size: number; at: number }> {
    return this.ask((id) => ({ t: "verify", id, item, version })).then((r) => r.ok);
  }

  upload(job: Job, file: File, folder: string, collision: Collision, saved?: Uint8Array, seen?: Seen) {
    this.post({ t: "upload", job, file, folder, collision, saved, seen });
  }

  /** Ends the worker: its memory, with every key and plaintext, is gone. */
  end() {
    this.worker.terminate();
    for (const w of this.waiting.values()) w.reject(new CoreError("locked", "the vault was locked"));
    this.waiting.clear();
  }
}
