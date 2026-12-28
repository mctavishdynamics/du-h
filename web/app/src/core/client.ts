// The page's side of the core worker: requests with answers, transfer
// events, and one worker per unlock.

import type { Signed } from "./fault";
import type { Collision, Fetch, Found, FromWorker, Job, Seen, ToWorker, Copy } from "./types";

export class CoreError extends Error {
  op = "";
  constructor(
    public kind: string,
    message: string,
  ) {
    super(message);
  }
}

const GONE = "the program of the page could not be loaded";

type Waiting = { resolve(v: { ok: any; data?: Uint8Array }): void; reject(e: Error): void };
type Listener = (m: FromWorker) => void;

export class Core {
  private worker = new Worker(new URL("./worker.ts", import.meta.url), { type: "module" });
  private waiting = new Map<number, Waiting>();
  private next = 1;
  private listeners = new Set<Listener>();
  private dead: CoreError | null = null;
  private asked = 0;
  private slowTimer = 0;

  constructor() {
    this.worker.onmessage = (e: MessageEvent<FromWorker>) => {
      const m = e.data;
      if (m.t === "answer") {
        const w = this.waiting.get(m.id);
        this.waiting.delete(m.id);
        if (m.error) w?.reject(new CoreError(m.error.kind, m.error.message));
        else w?.resolve({ ok: m.ok, data: m.data });
      } else if (m.t === "dead") this.die("dead", GONE);
      else if (m.t === "asked") this.wait(m.open);
      else for (const l of this.listeners) l(m);
    };
    this.worker.onerror = (e) => this.die("dead", e.message || GONE);
  }

  /** Ends every request, and each one that comes later. */
  private die(kind: string, message: string) {
    this.dead ??= new CoreError(kind, message);
    for (const w of this.waiting.values()) w.reject(this.dead);
    this.waiting.clear();
  }

  /** Set by the page: whether the service lets it wait. */
  onSlow: (slow: boolean) => void = () => {};
  private wait(open: number) {
    this.asked += open;
    clearTimeout(this.slowTimer);
    if (open < 0) this.onSlow(false);
    if (this.asked) this.slowTimer = window.setTimeout(() => this.onSlow(true), 3000);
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
      if (this.dead) return reject(this.dead);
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

  /** One verified part. With `verify` it also counts for the digest and the
   *  checksum of the whole file, so parts then come in order. */
  segment(item: string, version: string, index: number, copy?: Copy, signal?: AbortSignal, verify?: number) {
    return this.ask((id) => ({ t: "segment", id, item, version, index, copy, verify }), signal).then((r) => r.data!);
  }

  checked(item: string, version: string, verify: number): Promise<{ matches: boolean; crc: number }> {
    return this.ask((id) => ({ t: "checked", id, item, version, verify })).then((r) => r.ok);
  }

  copyPlan(item: string, version: string, copy: Copy): Promise<any> {
    return this.ask((id) => ({ t: "copyPlan", id, item, version, copy })).then((r) => r.ok);
  }

  convertible(): Promise<boolean> {
    return this.ask((id) => ({ t: "convertible", id })).then((r) => r.ok.yes);
  }

  /** `back` is a request that takes the video back; it is good once. */
  lend(item: string, version: string, lines: number): Promise<{ seconds: number; width: number; height: number; type: string; back: Signed }> {
    return this.ask((id) => ({ t: "lend", id, item, version, lines })).then((r) => r.ok);
  }

  /** The next piece of a video that the server converts, or none at its end. */
  converted(run: number, piece: number, at: number): Promise<{ data?: Uint8Array; back: Signed }> {
    return this.ask((id) => ({ t: "converted", id, run, piece, at })).then((r) => ({ data: r.data, back: r.ok.back }));
  }

  fetches(): Promise<{ able: boolean; unzips: boolean; fetches: Fetch[] }> {
    return this.ask((id) => ({ t: "fetches", id })).then((r) => r.ok);
  }

  fetchLook(of: { url: string } | { item: string }, signal?: AbortSignal): Promise<Found> {
    return this.ask((id) => ({ t: "fetchLook", id, of }), signal).then((r) => r.ok);
  }

  fetchStart(look: number, folder: string, name: string, unzip: boolean) {
    return this.ask((id) => ({ t: "fetchStart", id, look, folder, name, unzip }));
  }

  fetchDo(t: "fetchAgain" | "fetchEnd", fetch: string) {
    return this.ask((id) => ({ t, id, fetch }));
  }

  sidecar(item: string, version: string, role: string, signal?: AbortSignal) {
    return this.ask((id) => ({ t: "sidecar", id, item, version, role }), signal);
  }

  verify(item: string, version: string, signal?: AbortSignal): Promise<{ matches: boolean; size: number; at: number }> {
    return this.ask((id) => ({ t: "verify", id, item, version }), signal).then((r) => r.ok);
  }

  upload(job: Job, file: File, folder: string, collision: Collision, saved?: Uint8Array, seen?: Seen) {
    this.post({ t: "upload", job, file, folder, collision, saved, seen });
  }

  /** Ends the worker: its memory, with every key and plaintext, is gone. */
  end() {
    clearTimeout(this.slowTimer);
    this.worker.terminate();
    this.die("locked", "the vault was locked");
  }
}
