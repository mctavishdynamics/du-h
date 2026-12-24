// The state that surfaces share, and the actions on it.

import { batch, createMemo, createRoot, createSignal } from "solid-js";
import { createStore, produce, reconcile } from "solid-js/store";
import * as auth from "../core/auth";
import { Core, CoreError } from "../core/client";
import { device, savedUploads, type Device, type SavedUpload } from "../core/device";
import * as streams from "../core/streams";
import type { Collision, Entry, Facts, Folder, Job, Seen, Vault } from "../core/types";
import { plain } from "./format";

export type Phase = "loading" | "unreachable" | "signin" | "setup" | "unlock" | "kit" | "open";
export type View = "files" | "transfers" | "trash" | "devices" | "storage" | "settings";

export interface Target {
  targetId: string;
  role: string;
  kind: string;
  location: string;
  covered: number;
  lag: number;
  pendingObjects: number;
  pendingBytes: number;
  provisional: boolean;
  confirmed: { number: number; at: number; device: string } | null;
  lastError: string | null;
  failingSince: number | null;
  check: { at: number; checked: number; copied: number; repaired: number; lost: number } | null;
}

export const [phase, setPhase] = createSignal<Phase>("loading");
export const [problem, setProblem] = createSignal("");
export const [view, setView] = createSignal<View>("files");
export const [vault, setVault] = createSignal<Vault | null>(null);
export const [folderId, setFolderId] = createSignal("");
const [read, setRead] = createSignal<Folder | null>(null);
export const [folderError, setFolderError] = createSignal("");
export const [loadingFolder, setLoadingFolder] = createSignal(false);
export const [facts, setFacts] = createStore<Record<string, Facts>>({});
export const [jobs, setJobs] = createStore<Record<string, Job>>({});
export const [offline, setOffline] = createSignal(false);
export const [refreshedAt, setRefreshedAt] = createSignal(0);
export const [expired, setExpired] = createSignal(false);
export const [security, setSecurity] = createSignal("");
export const [coverage, setCoverage] = createSignal<{ head: number; targets: Target[] } | null>(null);
export const [interrupted, setInterrupted] = createSignal<SavedUpload[]>([]);
/** Versions that this browser read back in this session. */
export const [checked, setChecked] = createStore<Record<string, { at: number; ok: boolean }>>({});
/** Which versions have a preview, once asked. */
export const [previewed, setPreviewed] = createStore<Record<string, boolean>>({});
export const [toast, setToast] = createSignal<{ text: string; undo?: () => void } | null>(null);
/** Bytes per second that uploads may use; 0 is no limit. */
export const [limit, setLimit] = createSignal(0);
/** How many vaults the account had when this page connected. */
export const [vaults, setVaults] = createSignal(0);
/** Whether this browser still holds the kit, because it is not tested. */
export const [kitKept, setKitKept] = createSignal(false);
/** Why the state of the copies could not be read. */
export const [coverageError, setCoverageError] = createSignal("");
/** Counts changes of the vault, for surfaces that load by themselves. */
export const [epoch, setEpoch] = createSignal(0);

/** A change that shows before it is saved: it edits the rows of a list. The
 *  list is that of the folder `at`, or of search results without one. */
interface Edit {
  map: (rows: Entry[], at?: string) => Entry[];
}
const [edits, setEdits] = createSignal<Edit[]>([]);
export const edited = (rows: Entry[], at?: string) => edits().reduce((r, e) => e.map(r, at), rows);
/** The open folder with the changes that are still being saved. */
export const folder = createRoot(() =>
  createMemo(() => {
    const f = read();
    return f && edits().length ? { ...f, entries: edited(f.entries, f.id) } : f;
  }),
);
/** What the owner calls the vault. */
export const title = () => vault()?.name ?? `Vault ${vault()?.vaultId.slice(0, 8) ?? ""}`;

export let core = new Core();
export let config: auth.ClientConfig | null = null;

let toastTimer = 0;
export function say(text: string, undo?: () => void) {
  clearTimeout(toastTimer);
  setToast({ text, undo });
  toastTimer = window.setTimeout(() => setToast(null), undo ? 8000 : 5000);
}

/** Runs an action and says what went wrong. */
export async function attempt<T>(work: () => Promise<T>): Promise<T | undefined> {
  try {
    return await work();
  } catch (e) {
    note(e);
    say(plain(e));
  }
}

/** Puts a failure where it belongs: session, network or security. */
export function note(e: unknown) {
  const m = (e as Error)?.message ?? "";
  if ((e as CoreError)?.kind === "removed") void erased();
  else if (/security warning|rolled back|history of this vault forks/.test(m)) setSecurity(m);
  else if (/account session/.test(m)) setExpired(true);
  else if ((e as CoreError)?.kind === "access" || /unreachable/.test(m)) setOffline(true);
}

// -- starting --------------------------------------------------------------------

let csrf = "";
async function connect(): Promise<boolean> {
  const proof = await auth.session();
  if (!proof) return false;
  csrf = proof.csrf;
  setVaults(proof.vaults);
  await core.call("connect", { base: location.origin, csrf });
  setExpired(false);
  return true;
}

export async function start() {
  setPhase("loading");
  setProblem(auth.failure());
  try {
    config = await auth.clientConfig();
    void streams.register();
    if (!(await connect())) {
      setPhase("signin");
      return;
    }
  } catch {
    setPhase("unreachable");
    return;
  }
  setPhase((await device.get()) ? "unlock" : "setup");
}

export function signIn() {
  if (!config?.webSignIn) return void setProblem("This service has no browser sign-in configured.");
  auth.signIn();
}

/** Ends the account session. The keys stay protected in this browser. */
export async function signOut() {
  await auth.signOut(csrf);
  await lock();
}

// -- the device ----------------------------------------------------------------------

/** The kit goes with the device until its test, and is gone after it. */
async function untested() {
  const { kit } = (await core.call("sealKit")) as { kit: string | null };
  setKitKept(!!kit);
  return { kit: kit ?? undefined };
}

/** Keeps the device in this browser, sealed with the passphrase. */
export async function keepDevice(passphrase: string) {
  const v = (await core.call("vault")) as Vault;
  const { state } = await core.call("sealState", { passphrase });
  const mark = (await core.callWith("sealHead")).data;
  await device.put({ vaultId: v.vaultId, label: v.label, state, mark, ...(await untested()) });
}

/** Moves the rollback mark forward with the verified head, and keeps the
 *  recovery status with it. */
export async function keepMark() {
  const d = await device.get();
  if (!d) return;
  const mark = (await core.callWith("sealHead")).data;
  await device.put({ ...d, mark, ...(await untested()) });
}

export async function unlock(passphrase: string) {
  const d = (await device.get()) as Device;
  try {
    await core.callWith("openVault", { state: d.state, passphrase, ...(d.kit ? { kit: d.kit } : {}) }, d.mark);
  } catch (e) {
    if ((e as CoreError)?.kind === "removed") return void (await erased());
    throw e;
  }
  const { recovery } = (await core.call("vault")) as Vault;
  // Setup ended before a kit was saved: it goes on there, once.
  if (d.kit && recovery === "created") setPhase("kit");
  else await enter();
}

export async function enter() {
  const v = (await core.call("vault")) as Vault;
  batch(() => {
    setProblem("");
    setVault(v);
    setFolderId(v.root);
    setView("files");
    setPhase("open");
  });
  history.replaceState(here(), "");
  setInterrupted((await savedUploads.list()).filter((u) => u.vaultId === v.vaultId));
  await Promise.all([loadFolder(), loadCoverage()]);
  await keepMark().catch(() => {});
}

/** Locks: the worker ends, and everything decrypted goes with it. */
export async function lock() {
  core.end();
  wire(new Core());
  core.post({ t: "limit", bytesPerSecond: limit() });
  seen.clear();
  batch(() => {
    setVault(null);
    setRead(null);
    setEdits([]);
    setFacts(reconcile({}));
    setJobs(reconcile({}));
    setChecked(reconcile({}));
    setPreviewed(reconcile({}));
    setCoverage(null);
    setSecurity("");
    setPhase("loading");
  });
  for (const l of lockers) l();
  try {
    if (await connect()) setPhase((await device.get()) ? "unlock" : "setup");
    else setPhase("signin");
  } catch {
    setPhase("unreachable");
  }
}

const lockers = new Set<() => void>();
/** Runs `f` when the vault locks. */
export function onLock(f: () => void) {
  lockers.add(f);
  return () => lockers.delete(f);
}

export async function forgetDevice() {
  if ("caches" in window) await caches.delete("sealed-previews").catch(() => false);
  await device.forget();
  await lock();
}

/** The verified history says that an owner device removed this browser, so
 *  its keys and caches go. The core never says so on the word of the service. */
let erasing: Promise<void> | null = null;
export function erased() {
  setProblem("An owner device removed this browser from the vault. Its keys and cached data were deleted here.");
  return (erasing ??= forgetDevice().finally(() => (erasing = null)));
}

// -- reading ----------------------------------------------------------------------------

/** Folders as last read, shown at once while they are read again. */
const seen = new Map<string, Folder>();
let loadCount = 0;
let lastLoad: Promise<void> = Promise.resolve();
export function loadFolder(id = folderId()) {
  return (lastLoad = readFolder(id));
}
/** Until no reading of the folder is under way. */
async function settled() {
  for (let at; at !== lastLoad; ) await (at = lastLoad);
}

async function readFolder(id: string) {
  const mine = ++loadCount;
  setLoadingFolder(true);
  try {
    const f = (await core.call("folder", { id })) as Folder;
    if (mine !== loadCount || !vault()) return;
    seen.set(id, f);
    batch(() => {
      setRead(f);
      setFolderError("");
      setRefreshedAt(Date.now());
    });
  } catch (e) {
    if (mine !== loadCount) return;
    note(e);
    setFolderError(plain(e));
  } finally {
    if (mine === loadCount) setLoadingFolder(false);
  }
}

// -- Back and Forward: the history of the browser holds the surface and the
// random identifier of a folder, and no name.

interface Place {
  view: View;
  folder: string;
}
const here = (): Place => ({ view: view(), folder: folderId() });
const same = (s: Place | null) => s?.view === view() && s.folder === folderId();
function went() {
  if (!same(history.state)) history.pushState(here(), "");
}
addEventListener("popstate", (e: PopStateEvent) => {
  const to = e.state as Place | null;
  if (phase() !== "open" || !to?.view || same(to)) return;
  if (to.folder !== folderId()) void showFolder(to.folder);
  setView(to.view);
});

export function go(to: View) {
  setView(to);
  went();
}

export function openFolder(id: string) {
  const done = showFolder(id);
  went();
  return done;
}

function showFolder(id: string) {
  batch(() => {
    setView("files");
    setFolderId(id);
    const known = seen.get(id);
    if (known) setRead(known);
  });
  // The rows of the other folder stay for a moment rather than flicker.
  setTimeout(() => folderId() === id && read() && read()!.id !== id && setRead(null), 150);
  return loadFolder(id);
}

let wanted = new Set<string>();
let factTimer = 0;
/** Asks for the sizes and times of rows in view, a few at a time. */
export function wantFacts(entries: Entry[]) {
  for (const e of entries) if (e.kind === "file" && !facts[key(e)]) wanted.add(e.id);
  if (!wanted.size || factTimer) return;
  factTimer = window.setTimeout(async () => {
    const ids = [...wanted].slice(0, 60);
    wanted = new Set([...wanted].slice(60));
    try {
      const got = (await core.call("facts", { ids })) as Record<string, Facts & { version?: string }>;
      const byId = new Map(folder()?.entries.map((e) => [e.id, e]));
      for (const e of entries) byId.set(e.id, e);
      setFacts(
        produce((f) => {
          for (const [id, v] of Object.entries(got)) {
            const e = byId.get(id);
            if (e) f[key(e)] = v;
          }
        }),
      );
    } catch (e) {
      note(e);
    }
    factTimer = 0;
    if (wanted.size) wantFacts([]);
  }, 30);
}
export const key = (e: { id: string; version: string | null }) => `${e.id}/${e.version}`;

export async function loadCoverage() {
  try {
    setCoverage(await core.call("coverage"));
    setCoverageError("");
  } catch (e) {
    note(e);
    setCoverageError(plain(e));
  }
}

/** Reads the history again; other devices may have changed the vault. */
let refreshing = false;
export async function refresh() {
  if (refreshing || phase() !== "open") return;
  refreshing = true;
  try {
    const r = await core.call("refresh");
    batch(() => {
      setOffline(false);
      setRefreshedAt(Date.now());
    });
    if (r.changed) await changed();
  } catch (e) {
    note(e);
  } finally {
    refreshing = false;
  }
}

/** After a change of the vault by this browser or another device. */
export async function changed() {
  setEpoch((n) => n + 1);
  await Promise.all([
    loadFolder(),
    loadCoverage(),
    core.call("vault").then((v) => setVault(v)),
  ]);
  await keepMark().catch(() => {});
}

/** One signed change, then the new state. */
export async function change(op: string, params: Record<string, unknown>) {
  const r = await core.call(op, params);
  await changed();
  return r;
}

/** Shows a change at once and saves it behind the list. When it fails, the
 *  list shows the vault as it is, and the reason is said. */
export async function edit(map: Edit["map"], work: () => Promise<unknown>): Promise<boolean> {
  const mine: Edit = { map };
  setEdits((l) => [...l, mine]);
  let ok = true;
  try {
    await work();
  } catch (e) {
    ok = false;
    note(e);
    say(plain(e));
  }
  if (vault()) {
    void loadFolder();
    await settled();
  }
  setEdits((l) => l.filter((x) => x !== mine));
  if (ok && vault()) void changed().catch(note);
  return ok;
}

// -- transfers --------------------------------------------------------------------------

const files = new Map<string, File>();

function wire(c: Core) {
  core = c;
  c.listen((m) => {
    if (m.t === "job") {
      setJobs(m.job.id, reconcile(m.job));
      if (["complete", "canceled"].includes(m.job.state)) files.delete(m.job.id);
    } else if (m.t === "saved") {
      const v = vault();
      if (m.data && v)
        void savedUploads
          .put({ job: m.job, vaultId: v.vaultId, data: m.data, size: m.size, mtimeMs: m.mtimeMs })
          .catch(() => {});
      else {
        void savedUploads.remove(m.job).catch(() => {});
        setInterrupted((l) => l.filter((u) => u.job !== m.job));
      }
    } else if (m.t === "changed") void changed().catch(note);
  });
}
wire(core);

export function limitUploads(bytesPerSecond: number) {
  setLimit(bytesPerSecond);
  core.post({ t: "limit", bytesPerSecond });
}

const id = () => crypto.randomUUID();

export interface Incoming {
  file: File;
  /** The folder names from the drop, without the file itself. */
  path: string[];
}

export function enqueue(
  file: File,
  target: string,
  collision: Collision,
  batchId: string,
  seen?: Seen,
  name = file.name,
) {
  const job: Job = {
    id: id(),
    batch: batchId,
    direction: "upload",
    name,
    folder: target,
    state: "queued",
    reason: "",
    size: file.size,
    done: 0,
    retried: 0,
    retries: 0,
    speed: 0,
  };
  files.set(job.id, file);
  setJobs(job.id, job);
  core.upload(job, file, target, collision, undefined, seen);
}

/** Continues an upload that a reload interrupted, with the same file. */
export async function resumeSaved(u: SavedUpload, file: File) {
  if (file.size !== u.size) throw new Error("The chosen file has another size than the interrupted one.");
  if (file.lastModified !== u.mtimeMs)
    throw new Error("The chosen file changed since the upload started. Upload it as a new version instead.");
  const job: Job = {
    id: u.job, batch: u.job, direction: "upload", name: file.name, folder: "", state: "queued",
    reason: "", size: file.size, done: 0, retried: 0, retries: 0, speed: 0,
  };
  setInterrupted((l) => l.filter((x) => x.job !== u.job));
  files.set(job.id, file);
  setJobs(job.id, job);
  core.upload(job, file, "", "ask", u.data);
}

export async function dropSaved(u: SavedUpload) {
  await savedUploads.remove(u.job);
  setInterrupted((l) => l.filter((x) => x.job !== u.job));
}

export async function download(e: { id: string; name: string }, version?: string) {
  const job: Job = {
    id: id(), batch: id(), direction: "download", name: e.name, folder: "", state: "preparing",
    reason: "", size: 0, done: 0, retried: 0, retries: 0, speed: 0,
  };
  setJobs(job.id, job);
  const started = performance.now();
  const set = (p: Partial<Job>) => setJobs(job.id, p);
  try {
    const plan = await streams.download(
      core,
      e.id,
      version,
      (_, bytes) => {
        const done = jobs[job.id].done + bytes;
        set({ done, state: "transferring", speed: done / ((performance.now() - started) / 1000) });
      },
      (error) =>
        error
          ? set({ state: "failed", reason: plain(new Error(error)), error })
          : set({ state: "complete", reason: "Verified against the whole-file digest." }),
    );
    set({ size: plan.size, name: plan.name });
  } catch (err) {
    note(err);
    set({ state: "failed", reason: plain(err) });
  }
}

export const active = () =>
  Object.values(jobs).filter((j) => !["complete", "canceled", "failed"].includes(j.state));

export function clearFinished() {
  setJobs(
    produce((all) => {
      for (const [k, j] of Object.entries(all))
        if (["complete", "canceled", "failed"].includes(j.state)) delete all[k];
    }),
  );
}

// The page asks again when it comes back and every half minute.
setInterval(() => {
  if (document.visibilityState === "visible") void refresh();
}, 30_000);
addEventListener("online", () => void refresh());
addEventListener("offline", () => setOffline(true));
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible") void refresh();
});
addEventListener("beforeunload", (e) => {
  if (edits().length || active().some((j) => j.direction === "upload")) e.preventDefault();
});
