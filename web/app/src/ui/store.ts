// The state that surfaces share, and the actions on it.

import { batch, createMemo, createRoot, createSignal } from "solid-js";
import { createStore, produce, reconcile } from "solid-js/store";
import * as auth from "../core/auth";
import { Core, CoreError } from "../core/client";
import { device, persist, savedUploads, type Device, type SavedUpload } from "../core/device";
import * as streams from "../core/streams";
import type { Collision, Entry, Facts, Folder, Job, Vault } from "../core/types";
import { plain } from "./format";

export type Phase = "loading" | "unreachable" | "updated" | "signin" | "setup" | "unlock" | "kit" | "open";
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
/** An upload that did not end when its page closed. */
export interface Interrupted {
  job: string;
  /** Unknown for records of an earlier version. */
  name?: string;
  folder: string;
  /** The folders of the drop above the file. */
  path: string[];
  collision: Collision;
  size: number;
  mtimeMs: number;
  /** The receipts so far; without them the upload starts anew. */
  data?: Uint8Array;
}
export const [interrupted, setInterrupted] = createSignal<Interrupted[]>([]);
/** The service lets a request wait. */
export const [slow, setSlow] = createSignal(false);
/** Whether the browser promised to keep the keys; null until it said so. */
export const [persistent, setPersistent] = createSignal<boolean | null>(null);
/** Counts the previews that this browser made for a version. */
export const [remade, setRemade] = createStore<Record<string, number>>({});
/** Counts what the owner opens, also when it is open already. */
export const [visits, setVisits] = createSignal(0);
/** Lock or sign out waits for an answer about work that is not finished. */
export const [leaving, setLeaving] = createSignal<{ go: () => void; count: number; how: "Lock" | "Sign out" } | null>(null);
/** Versions that this browser read back in this session. */
export const [checked, setChecked] = createStore<Record<string, { at: number; ok: boolean }>>({});
/** Which versions have a preview, once asked. */
export const [previewed, setPreviewed] = createStore<Record<string, boolean>>({});
export const [toast, setToast] = createSignal<{ text: string; undo?: () => void } | null>(null);
/** Bytes per second that uploads may use; 0 is no limit. */
export const [limit, setLimit] = createSignal(Number(localStorage.getItem("upload-limit")) || 0);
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
  if (/security warning|rolled back|history of this vault forks/.test(m)) setSecurity(m);
  else if (/account session/.test(m)) setExpired(true);
  else if ((e as CoreError)?.kind === "network" || /unreachable|no answer from the service/.test(m)) setOffline(true);
}

// -- starting --------------------------------------------------------------------

/** The page cannot reach the service, or its own files are gone because the
 *  service has a newer version. A locked page then loads that by itself,
 *  once, so that a lasting fault does not load it for ever. */
function cannotStart(e: unknown) {
  if ((e as CoreError)?.kind !== "dead") return setPhase("unreachable");
  if (!sessionStorage.getItem("reloaded")) {
    sessionStorage.setItem("reloaded", "1");
    return location.reload();
  }
  setPhase("updated");
}

let csrf = "";
async function connect(): Promise<boolean> {
  const proof = await auth.session();
  if (!proof) return false;
  csrf = proof.csrf;
  setVaults(proof.vaults);
  await core.call("connect", { base: location.origin, csrf });
  setExpired(false);
  sessionStorage.removeItem("reloaded");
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
  } catch (e) {
    return void cannotStart(e);
  }
  setPhase((await device.get()) ? "unlock" : "setup");
}

export function signIn() {
  if (!config?.webSignIn) return void setProblem("This service has no browser sign-in configured.");
  auth.signIn();
}

/** Ends the account session. The keys stay protected in this browser. */
export function signOut() {
  leave(async () => {
    await auth.signOut(csrf);
    await lock();
  }, "Sign out");
}

/** What ends when the vault locks: uploads, downloads and changes that are
 *  being saved. */
export const unfinished = () => active().length + gathering().length + edits().length;

/** Leaves the open vault, after a question when that would end work. */
export function leave(go: () => unknown, how: "Lock" | "Sign out" = "Lock") {
  const count = unfinished();
  if (count) setLeaving({ go: () => void go(), count, how });
  else void go();
}

// -- the device ----------------------------------------------------------------------

/** The kit goes with the device until its test, and is gone after it. */
async function untested() {
  const { kit } = (await core.call("sealKit")) as { kit: string | null };
  setKitKept(!!kit);
  return { kit: kit ?? undefined };
}

let promising = false;
/** Asks the browser once per page to keep the keys when space is short. */
function keepStorage() {
  if (promising || persistent()) return;
  promising = true;
  // The person may be asked, and nothing waits for the answer.
  void persist().then(setPersistent, () => setPersistent(false)).finally(() => (promising = false));
}

/** Keeps the device in this browser, sealed with the passphrase. */
export async function keepDevice(passphrase: string) {
  const v = (await core.call("vault")) as Vault;
  const { state } = await core.call("sealState", { passphrase });
  const mark = (await core.callWith("sealHead")).data;
  await device.put({ vaultId: v.vaultId, label: v.label, state, mark, ...(await untested()) });
  keepStorage();
}

/** Moves the rollback mark forward with the verified head, and keeps the
 *  recovery status with it. */
export async function keepMark() {
  const mark = (await core.callWith("sealHead")).data;
  // The sealed state stays as it is: the passphrase may change meanwhile.
  await device.update({ mark, ...(await untested()) });
}

export async function unlock(passphrase: string) {
  const d = (await device.get()) as Device;
  await core.callWith("openVault", { state: d.state, passphrase, ...(d.kit ? { kit: d.kit } : {}) }, d.mark);
  const { recovery } = (await core.call("vault")) as Vault;
  // Setup ended before a kit was saved: it goes on there, once.
  if (d.kit && recovery === "created") setPhase("kit");
  else await enter();
}

export async function enter() {
  const v = (await core.call("vault")) as Vault;
  batch(() => {
    setVault(v);
    setFolderId(v.root);
    setView("files");
    setPhase("open");
  });
  history.replaceState(here(), "");
  keepStorage();
  await loadInterrupted(v.vaultId).catch(() => {});
  await Promise.all([loadFolder(), loadCoverage()]);
  await keepMark().catch(() => {});
}

/** Locks: the worker ends, and everything decrypted goes with it. */
export async function lock() {
  core.end();
  wire(new Core());
  seen.clear();
  batch(() => {
    setVault(null);
    setRead(null);
    setEdits([]);
    setFacts(reconcile({}));
    setJobs(reconcile({}));
    setChecked(reconcile({}));
    setPreviewed(reconcile({}));
    setInterrupted([]);
    setLeaving(null);
    setSlow(false);
    setToast(null);
    setAnnounced("");
    setCoverage(null);
    setSecurity("");
    setPhase("loading");
  });
  for (const l of lockers) l();
  try {
    if (await connect()) setPhase((await device.get()) ? "unlock" : "setup");
    else setPhase("signin");
  } catch (e) {
    cannotStart(e);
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
  setVisits((n) => n + 1);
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
    if (offline()) core.post({ t: "nudge" });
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

/** After an upload of this browser ended. While others run, the list is
 *  read again at most once a second and everything else every ten: each
 *  reading waits for the worker that seals the files. */
let soonTimer = 0;
let tailTimer = 0;
let missed = false;
let listAt = 0;
let allAt = 0;
function uploaded() {
  if (soonTimer) return void (missed = true);
  soonTimer = window.setTimeout(async () => {
    missed = false;
    try {
      if (phase() !== "open") return;
      if (!busy() || performance.now() - allAt >= 10_000) await changed();
      else {
        await loadFolder();
        // What this reading leaves out follows, also when no upload ends.
        tailTimer ||= window.setTimeout(() => ((tailTimer = 0), uploaded()), 10_000);
      }
    } catch (e) {
      note(e);
    } finally {
      listAt = performance.now();
      soonTimer = 0;
      if (missed) uploaded();
    }
  }, busy() ? Math.max(0, listAt + 1000 - performance.now()) : 0);
}
/** Whether an upload moves, or soon does. */
const busy = () =>
  Object.values(jobs).some((j) => j.direction === "upload" && ["queued", "preparing", "transferring", "publishing"].includes(j.state));

/** After a change of the vault by this browser or another device. */
export async function changed() {
  allAt = performance.now();
  clearTimeout(tailTimer);
  tailTimer = 0;
  if (phase() !== "open") return;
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

/** What a screen reader hears about transfers: each problem at once, and
 *  what ended well together, at most every five seconds. */
export const [announced, setAnnounced] = createSignal("");
let fine: Job[] = [];
let fineTimer = 0;
function ended(before: Job["state"] | undefined, j: Job) {
  if (before === j.state) return;
  if (j.state === "failed" || j.state === "blocked") setAnnounced(`${j.name}: the ${j.direction} ${j.state === "failed" ? "failed" : "needs you"}. ${j.reason}`);
  if (j.state !== "complete") return;
  fine.push(j);
  fineTimer ||= window.setTimeout(() => {
    fineTimer = 0;
    const l = fine;
    fine = [];
    if (phase() === "open") setAnnounced(l.length === 1 ? `${l[0].name}: the ${l[0].direction} is complete.` : `${l.length} transfers are complete.`);
  }, 5000);
}

function wire(c: Core) {
  core = c;
  c.listen((m) => {
    if (m.t === "job") {
      const before = jobs[m.job.id]?.state;
      setJobs(m.job.id, reconcile(m.job));
      ended(before, m.job);
      if (["complete", "canceled"].includes(m.job.state)) files.delete(m.job.id);
    } else if (m.t === "saved") {
      if (m.data) void savedUploads.progress(m.job, m.data).catch(() => {});
      else forget([m.job]);
    } else if (m.t === "previews") setRemade(m.version, (n) => (n ?? 0) + 1);
    else if (m.t === "changed") uploaded();
  });
  c.onSlow = setSlow;
  c.post({ t: "limit", bytesPerSecond: limit() });
}
wire(core);

export function limitUploads(bytesPerSecond: number) {
  setLimit(bytesPerSecond);
  localStorage.setItem("upload-limit", String(bytesPerSecond));
  core.post({ t: "limit", bytesPerSecond });
}

const id = (): string => crypto.randomUUID();

export interface Incoming {
  file: File;
  /** The folder names from the drop, without the file itself. */
  path: string[];
}

/** A file on its way into a folder of the vault. */
export interface Upload extends Incoming {
  target: string;
  collision: Collision;
}

const jobOf = (u: { file: File; target: string; name: string }, batchId: string, jobId = id()): Job => ({
  id: jobId, batch: batchId, direction: "upload", name: u.name, folder: u.target, state: "queued",
  reason: "", size: u.file.size, done: 0, retried: 0, retries: 0, speed: 0,
});

/** Files that are written down at once. */
const NOTED = 200;

/** Queues files. Each is written down for this device before it starts, so
 *  that a page that closes leaves none without a trace. */
export function enqueue(list: Upload[], batchId: string, jobIds: string[] = []) {
  const vaultId = vault()?.vaultId;
  if (!vaultId) return;
  const made = list.map((u, i) => ({ u, job: jobOf({ ...u, name: u.file.name }, batchId, jobIds[i]) }));
  batch(() => {
    for (const { u, job } of made) {
      files.set(job.id, u.file);
      setJobs(job.id, job);
    }
  });
  for (let i = 0; i < made.length; i += NOTED) {
    const some = made.slice(i, i + NOTED);
    const notes = some.map(({ u, job }) => ({
      name: job.name, folder: u.target, path: u.path, collision: u.collision, size: u.file.size, mtimeMs: u.file.lastModified,
    }));
    void core
      .call<{ sealed: string[] }>("sealNotes", { notes })
      .then(({ sealed }) => savedUploads.add(some.map(({ job }, n) => ({ job: job.id, vaultId, note: sealed[n] }))))
      .catch(() => {});
    // The worker answers in order: the note comes before the upload ends.
    for (const { u, job } of some) core.upload(job, u.file, u.target, u.collision);
  }
}

async function loadInterrupted(vaultId: string) {
  const list = (await savedUploads.list()).filter((u) => u.vaultId === vaultId);
  if (!list.length) return void setInterrupted([]);
  const { notes } = await core.call<{ notes: (Omit<Interrupted, "job" | "data"> | null)[] }>("openNotes", {
    sealed: list.map((u) => u.note ?? ""),
  });
  setInterrupted(
    list.flatMap((u: SavedUpload, i): Interrupted[] => {
      const n = notes[i];
      if (n) return [{ ...n, job: u.job, data: u.data }];
      // An earlier version kept the receipts with size and time only.
      if (!u.data) return [];
      return [{ job: u.job, folder: "", path: [], collision: "ask", size: u.size ?? 0, mtimeMs: u.mtimeMs ?? 0, data: u.data }];
    }),
  );
}

/** Whether a chosen file is the one that was interrupted. */
const matches = (u: Interrupted, f: File) =>
  u.size === f.size && u.mtimeMs === f.lastModified && (!u.name || u.name === f.name);

/** Continues interrupted uploads with the files that the owner chose
 *  again. The answer is how many of the files belong to none of them. */
export function resumeSaved(chosen: File[], of = interrupted()): number {
  const left = [...of];
  const go: { u: Interrupted; file: File }[] = [];
  let unknown = 0;
  for (const file of chosen) {
    const inside = file.webkitRelativePath.split("/").slice(0, -1).join("/");
    const fits = left.filter((u) => matches(u, file));
    const u = fits.find((x) => inside && x.path.join("/") === inside) ?? fits[0];
    if (!u) {
      unknown++;
      continue;
    }
    left.splice(left.indexOf(u), 1);
    go.push({ u, file });
  }
  const taken = new Set(go.map((x) => x.u.job));
  setInterrupted((l) => l.filter((x) => !taken.has(x.job)));
  const batchId = id();
  const anew = go.filter((x) => !x.u.data);
  enqueue(anew.map(({ u, file }) => ({ file, path: u.path, target: u.folder, collision: u.collision })), batchId, anew.map((x) => x.u.job));
  for (const { u, file } of go) {
    if (!u.data) continue;
    const job = jobOf({ file, target: u.folder, name: u.name ?? file.name }, batchId, u.job);
    files.set(job.id, file);
    setJobs(job.id, job);
    core.upload(job, file, u.folder, u.collision, u.data);
  }
  return unknown;
}

/** Forgets what was written down about uploads. */
export function forget(list: string[]) {
  void savedUploads.remove(list).catch(() => {});
  const gone = new Set(list);
  if (interrupted().some((u) => gone.has(u.job))) setInterrupted((l) => l.filter((u) => !gone.has(u.job)));
}

/** Files that were chosen or dropped and are not in the queue yet. */
export interface Gathering {
  files: number;
  folders: number;
  made: number;
  stop: () => void;
}
export const [gathering, setGathering] = createSignal<Gathering[]>([]);

export async function download(e: { id: string; name: string }, version?: string) {
  const job: Job = {
    id: id(), batch: id(), direction: "download", name: e.name, folder: "", state: "preparing",
    reason: "", size: 0, done: 0, retried: 0, retries: 0, speed: 0,
  };
  setJobs(job.id, job);
  const started = performance.now();
  const set = (p: Partial<Job>) => {
    const before = jobs[job.id]?.state;
    // It may have been taken off the list, or the vault is locked.
    if (!before) return;
    setJobs(job.id, p);
    ended(before, jobs[job.id]);
  };
  try {
    const plan = await streams.download(
      core,
      e.id,
      version,
      (_, bytes) => {
        const done = (jobs[job.id]?.done ?? 0) + bytes;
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

/** Clears what ended well. A failure stays until the owner dismisses it. */
export function clearFinished() {
  dismiss(Object.values(jobs).filter((j) => ["complete", "canceled"].includes(j.state)).map((j) => j.id));
}

/** Takes jobs that ended off the list. */
export function dismiss(ids: string[]) {
  setJobs(
    produce((all) => {
      for (const k of ids) delete all[k];
    }),
  );
}

// The page asks again when it comes back and every half minute, and more
// often while the service does not answer.
let ticks = 0;
setInterval(() => {
  if (document.visibilityState === "visible" && (++ticks % 6 === 0 || offline())) void refresh();
}, 5000);
addEventListener("online", () => void refresh());
addEventListener("offline", () => setOffline(true));
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible") void refresh();
});
addEventListener("beforeunload", (e) => {
  if (phase() === "open" && unfinished()) e.preventDefault();
});
