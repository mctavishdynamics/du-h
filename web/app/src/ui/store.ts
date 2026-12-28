// The state that surfaces share, and the actions on it.

import { batch, createMemo, createRoot, createSignal, onCleanup } from "solid-js";
import { createStore, produce, reconcile } from "solid-js/store";
import * as auth from "../core/auth";
import { Core, CoreError } from "../core/client";
import { device, persist, ring as sharedRing, savedUploads, type Device, type SavedUpload } from "../core/device";
import * as kept from "../core/kept";
import { named, SHARED } from "../core/place";
import * as ring from "../core/ring";
import * as streams from "../core/streams";
import type { Collision, Entry, Facts, Fetch, Folder, IndexState, Job, Seen, Usage, Vault } from "../core/types";
import { codeOf } from "../core/fault";
import { plain, plural, size } from "./format";
import { above, offer } from "./port";

export type Phase = "loading" | "unreachable" | "updated" | "signin" | "signedin" | "setup" | "unlock" | "kit" | "decision" | "open" | "shares" | "shut";
export type View = "files" | "recent" | "shared" | "transfers" | "trash" | "devices" | "people" | "storage" | "settings";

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
  check: { at: number; checked: number; copied: number; repaired: number; lost: number; unreadable?: number; unexplained?: number } | null;
  missing?: number;
  extraError?: string | null;
  space?: { totalBytes: number; freeBytes: number } | null;
  partial?: boolean;
  report?: { at: number; fit: boolean; flags: { name: string; result: "yes" | "no" | "untested"; needed: boolean; note?: string }[] };
  quotas?: { kind: "data" | "staging" | "cache"; usedBytes: number; limitBytes: number }[];
  state?: "active" | "read-only" | "draining" | "retired";
  drain?: { done: boolean; leftObjects: number | null; why: string | null };
  stored?: { bytes: number; objects: number };
}
export interface Placement { spread: boolean; copies: number; shortObjects: number; shortBytes: number }
export interface DatabaseBackup { state: string; at: number | null; testedAt: number | null; testProblem: string | null }

export const [phase, setPhase] = createSignal<Phase>("loading");
export const [problem, setProblem] = createSignal("");
/** What to know after the vault closed, such as where else to remove it. */
export const [parting, setParting] = createSignal("");
export const [view, setView] = createSignal<View>("files");
export const [vault, setVault] = createSignal<Vault | null>(null);
export const [folderId, setFolderId] = createSignal("");
const [read, setRead] = createSignal<Folder | null>(null);
export const [folderError, setFolderError] = createSignal("");
export const [loadingFolder, setLoadingFolder] = createSignal(false);
export const [facts, setFacts] = createStore<Record<string, Facts>>({});
export const [jobs, setJobs] = createStore<Record<string, Job>>({});
/** What the server downloads from the web, and whether it does that at all. */
export const [fetches, setFetches] = createStore<{ able: boolean; unzips: boolean; list: Fetch[] }>({ able: false, unzips: false, list: [] });
export const [offline, setOffline] = createSignal(false);
export const [refreshedAt, setRefreshedAt] = createSignal(0);
export const [expired, setExpired] = createSignal(false);
export const [security, setSecurity] = createSignal("");
export const [coverage, setCoverage] = createSignal<{ head: number; targets: Target[]; usage?: Usage; databaseBackup?: DatabaseBackup; placement?: Placement } | null>(null);
/** An upload that did not end when its page closed. */
export interface Interrupted {
  job: string;
  /** Unknown for records of an earlier version. */
  name?: string;
  folder: string;
  /** The folders of the drop above the file. */
  path: string[];
  collision: Collision;
  seen?: Seen;
  size: number;
  mtimeMs: number;
  /** The receipts so far; without them the upload starts anew. */
  data?: Uint8Array;
  /** The browser cannot read what it wrote down, so nothing names the file. */
  unreadable?: boolean;
}
export const [interrupted, setInterrupted] = createSignal<Interrupted[]>([]);
/** The service lets a request wait. */
export const [slow, setSlow] = createSignal(false);
/** Whether the browser promised to keep the keys; null until it said so. */
export const [persistent, setPersistent] = createSignal<boolean | null>(null);
/** What the content index of the search is doing. */
export const [indexing, setIndexing] = createSignal<IndexState>({ reading: false, waiting: 0, shown: 0, error: "" });
/** Builds the content index again; the search goes on with the former one. */
export const rebuildIndex = () => core.call("rebuildIndex");

/** Counts the previews that this browser made for a version. */
export const [remade, setRemade] = createStore<Record<string, number>>({});
/** Counts what the owner opens, also when it is open already. */
export const [visits, setVisits] = createSignal(0);
/** Lock or sign out waits for an answer about work that is not finished. */
export const [leaving, setLeaving] = createSignal<{ go: () => void; count: number; names: string[]; how: "Lock" | "Sign out" } | null>(null);
/** Versions that this browser read back in this session. */
export const [checked, setChecked] = createStore<Record<string, { at: number; ok: boolean }>>({});
/** Which versions have a preview, once asked. */
export const [previewed, setPreviewed] = createStore<Record<string, boolean>>({});
/** What the page says for a while. An error stays until it is closed. */
export interface Message {
  id: number;
  text: string;
  /** Takes the change back. */
  undo?: () => Promise<unknown>;
  error?: boolean;
}
export const [messages, setMessages] = createSignal<Message[]>([]);
/** Requests of new devices that wait for this owner device. */
export interface Ask {
  request: string;
  platform: string;
  device: string;
  capabilities: string;
  expiresAt: number;
  /** The two apps compute the code in different ways, so nothing can be
   *  approved; `newer` when this page is the one to update. */
  outdated?: boolean;
  newer?: boolean;
  /** The invited person in a shared folder whose device it is. */
  member?: string;
}
export const [asks, setAsks] = createSignal<Ask[]>([]);
/** Bytes per second that uploads may use; 0 is no limit. */
export const [limit, setLimit] = createSignal(Number(localStorage.getItem("upload-limit")) || 0);
/** How many vaults the account had when this page connected. */
export const [vaults, setVaults] = createSignal(0);
/** Whether this browser still holds the kit, because it is not tested. */
export const [kitKept, setKitKept] = createSignal(false);
/** When this browser last found the history whole, in seconds. */
export const [verifiedAt, setVerifiedAt] = createSignal(0);
/** What a browser that joined a moment ago says once: nothing vouches for
 *  the state that it received. */
export const [firstSight, setFirstSight] = createSignal<{ text: string; head: number } | null>(null);
/** This browser keeps nothing: the vault is gone from it with the tab. */
export const [temporary, setTemporary] = createSignal(false);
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
export const title = () => vault()?.name ?? `${SHARED ? "Shared folder" : "Vault"} ${vault()?.vaultId.slice(0, 8) ?? ""}`;

export let core = new Core();
export let config: auth.ClientConfig | null = null;

let said = 0;
/** At most three at once: the oldest that is no error goes first. */
function tell(m: Omit<Message, "id">) {
  setMessages((l) => {
    // A plain message takes the place of the one before it; what can be undone
    // and what went wrong stays beside it.
    const same = l.filter((x) => x.undo || (x.error && x.text !== m.text));
    const next = [...same, { ...m, id: ++said }];
    while (next.length > 3) next.splice(Math.max(0, next.findIndex((x) => !x.error)), 1);
    return next;
  });
}
/** What can be taken back, from the first change to the last. */
let steps: { id: number; back: () => Promise<unknown> }[] = [];
export function say(text: string, undo?: () => Promise<unknown>) {
  tell({ text, undo });
  if (undo) steps.push({ id: said, back: undo });
}
/** Takes back the change of a message, or the last one. A step that cannot
 *  be taken back any more says why, and is gone. */
export async function takeBack(id = steps.at(-1)?.id) {
  const step = steps.find((s) => s.id === id);
  if (!step) return;
  steps = steps.filter((s) => s !== step);
  unsay(step.id);
  try {
    await step.back();
  } catch (e) {
    if (!vault()) return;
    note(e);
    fail(`This cannot be taken back: ${plain(e)}`);
  }
}
export const fail = (text: string) => tell({ text, error: true });
export const unsay = (id: number) => setMessages((l) => l.filter((m) => m.id !== id));

/** Runs an action and says what went wrong. */
export async function attempt<T>(work: () => Promise<T>): Promise<T | undefined> {
  try {
    return await work();
  } catch (e) {
    note(e);
    fail(plain(e));
  }
}

/** The core refuses a history that does not go on from the verified one. */
const UNSOUND = /security warning|rolled back|history of this vault forks/;

/** Puts a failure where it belongs: session, network or security. */
export function note(e: unknown) {
  const m = (e as Error)?.message ?? "";
  if ((e as CoreError)?.kind === "removed") void erased();
  else if (UNSOUND.test(m)) {
    setSecurity(m);
    if (phase() === "open") void decide().catch(() => {});
  }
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
/** What a further core of this page needs to connect. */
export const session = () => ({ base: location.origin, csrf });
/** The build of the service. It names it only to a session with its proof. */
export async function serviceBuild(): Promise<string> {
  const r = await fetch("/v1/protocol", { headers: { "drive-csrf": csrf } });
  return ((await r.json()) as { service?: string }).service ?? "";
}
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
    if (auth.cameFrom() === "/console") return location.replace("/console");
  } catch (e) {
    return void cannotStart(e);
  }
  if (SHARED) return void (await openShared());
  if (await takenUp()) return void setPhase("signedin");
  await proceed();
}

/** Opens the shared folder of this frame. Its keys were unlocked with those
 *  of the page around it. */
async function openShared() {
  try {
    if (!above?.secret()) throw new Error("the drive around this folder is locked");
    if (!(await device.get())) throw new Error("this browser has no key of the shared folder");
    await unlock(above.secret());
  } catch (e) {
    note(e);
    if (phase() !== "loading") return;
    setProblem(removed(e) ? "The service gives this browser nothing of the folder. Its owner may have removed you, or this browser." : plain(e));
    setPhase("shut");
  }
}

/** From the account to the device of this browser. */
export async function proceed() {
  // A person without a vault of their own may have shared folders here.
  setPhase((await present()) || (await ringed()) ? "unlock" : "setup");
}
const ringed = async () => !!(await sharedRing.get());

/** Whether this browser has a device. What was kept for one goes with it. */
async function present() {
  if (await device.get()) return true;
  void dropKept();
  return false;
}

// -- the account session ends while the vault is open --------------------------------

const tabs = "BroadcastChannel" in window ? new BroadcastChannel("drive-sign-in") : null;
/** Whether an open vault in another tab waits for this sign-in. */
function takenUp(): Promise<boolean> {
  if (!tabs) return Promise.resolve(false);
  return new Promise((done) => {
    const heard = (e: MessageEvent) => e.data === "thanks" && done(true);
    tabs.addEventListener("message", heard);
    tabs.postMessage("signed in");
    setTimeout(() => (tabs.removeEventListener("message", heard), done(false)), 150);
  });
}
tabs?.addEventListener("message", (e) => {
  if (e.data === "keep nothing") keepsNone = true;
  if (e.data !== "signed in" || !expired() || phase() !== "open") return;
  tabs.postMessage("thanks");
  void resume();
});

/** Signs in again beside the open vault, which stays as it is. */
export function signInAgain() {
  window.open("/auth/sign-in", "_blank");
}

const SESSION_OVER = "The account session ended; sign in again.";
let resuming = false;
/** Takes the new session of the account and goes on with the uploads. */
async function resume() {
  if (resuming || !expired() || phase() !== "open") return;
  resuming = true;
  try {
    if (!(await connect())) return;
    setOffline(false);
    for (const j of Object.values(jobs))
      if (j.direction === "upload" && j.state === "blocked" && j.reason === SESSION_OVER) core.post({ t: "resume", job: j.id });
    await changed();
    say("You are signed in again.");
  } catch (e) {
    note(e);
  } finally {
    resuming = false;
  }
}
setInterval(() => expired() && document.visibilityState === "visible" && void resume(), 3000);

// -- locking after a time without input ----------------------------------------------

/** Minutes without input after which this browser locks; 0 is never. */
const chosen = localStorage.getItem("lock-after");
export const [lockAfter, setLockAfter] = createSignal(chosen === null ? 60 : Number(chosen) || 0);
export function lockAfterMinutes(n: number) {
  setLockAfter(n);
  localStorage.setItem("lock-after", String(n));
}
let touched = Date.now();
for (const t of ["pointerdown", "pointermove", "keydown", "wheel", "touchstart"])
  addEventListener(t, () => (above ? above.touch() : touch()), { passive: true, capture: true });
/** Input in this page, or in a frame of it. */
export function touch() {
  touched = Date.now();
}
/** What the frames of the shared folders have under way. */
let framed = { working: () => false, unfinished: () => 0, names: (): string[] => [] };
export const setFramed = (f: typeof framed) => void (framed = f);
/** Work of other parts of the page, as whether it goes on. */
export const checking: (() => boolean)[] = [];
/** Whether something goes on that a lock would end. */
const works = () =>
  Object.values(jobs).some((j) => ["queued", "preparing", "transferring", "waitingForNetwork", "publishing"].includes(j.state)) ||
  gathering().length > 0 || edits().length > 0 || checking.some((f) => f()) || [...document.querySelectorAll("video")].some((v) => !v.paused && !v.ended);
const working = () => works() || framed.working();
async function lockWhenIdle() {
  // The page around a frame locks both.
  if (SHARED) return;
  if (phase() !== "open" && phase() !== "shares") return void (touched = Date.now());
  if (!lockAfter() || Date.now() - touched < lockAfter() * 60_000 || working()) return;
  const minutes = lockAfter();
  if (temporary()) await auth.signOut(csrf).catch(() => {});
  await lock();
  setParting(`Locked after ${minutes < 60 ? plural(minutes, "minute") : plural(minutes / 60, "hour")} without input.`);
}
setInterval(() => void lockWhenIdle(), 5000);
document.addEventListener("visibilitychange", () => document.visibilityState === "visible" && void lockWhenIdle());

export function signIn() {
  if (!config?.webSignIn) return void setProblem("This service has no browser sign-in configured.");
  auth.signIn();
}

/** Ends the account session. The keys stay protected in this browser. */
export function signOut() {
  if (above) return above.leave("Sign out");
  leave(async () => {
    await auth.signOut(csrf);
    tabs?.postMessage("keep nothing");
    await dropKept();
    await lock();
    await kept.clearAll().catch(() => {});
  }, "Sign out");
}

/** Closes a temporary browser: it forgets the vault and the account. */
export function close() {
  leave(async () => {
    const name = vault()?.label;
    await auth.signOut(csrf).catch(() => {});
    await lock();
    setParting(`This browser kept nothing. Remove ${name} in Devices on a device with full access when you no longer use it.`);
  }, "Lock");
}

/** What ends when the vault locks: uploads, downloads and changes that are
 *  being saved. */
const mine = () => active().length + gathering().length + edits().length;
export const unfinished = () => mine() + framed.unfinished();

/** Leaves the open vault, after a question when that would end work. */
export function leave(go: () => unknown, how: "Lock" | "Sign out" = "Lock") {
  if (above) return above.leave(how);
  const count = unfinished();
  if (count) setLeaving({ go: () => void go(), count, names: [...active().map((j) => j.name), ...framed.names()], how });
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
  if (promising || persistent() || temporary()) return;
  promising = true;
  // The person may be asked, and nothing waits for the answer.
  void persist().then(setPersistent, () => setPersistent(false)).finally(() => (promising = false));
}

/** Keeps the device in this browser, sealed with the passphrase. */
export async function keepDevice(passphrase: string) {
  const v = (await core.call("vault")) as Vault;
  const { state } = await core.call("sealState", { passphrase });
  const mark = await core.callWith("sealHead");
  const sealed = await ring.seal(core, passphrase);
  await device.put({ vaultId: v.vaultId, deviceId: v.deviceId, label: v.label, state, mark: mark.data, head: mark.ok.head, ...(await untested()) }, sealed);
  keepStorage();
}

/** Moves the rollback mark forward with the verified head, and keeps the
 *  recovery status with it. */
export async function keepMark() {
  if (temporary()) return;
  const { ok, data } = await core.callWith("sealHead");
  // The sealed state stays as it is: the passphrase may change meanwhile.
  await device.raise(ok.head, { mark: data, ...(await untested()) });
}

/** The same where the change is made already: what this browser could not
 *  write down is said, and undoes nothing. */
async function keepMarkOrSay() {
  const mine = core;
  try {
    await keepMark();
    // Never ahead of the mark, which is what the next unlock is held to.
    keepVault();
  } catch (e) {
    if (mine !== core || (e as CoreError).kind === "locked") return;
    note(e);
    fail(`This browser could not write down the newest state of the vault: ${plain(e)}. Your change is saved. Make room in the browser, or the vault may open here with a warning.`);
  }
}

// -- what the next unlock need not read again -----------------------------------------

/** The chunks in this browser that the core goes on from. */
let followed: Pick<kept.Meta, "writer" | "chunks"> | null = null;
/** Nothing is kept any more until the next unlock: it was deleted, or this
 *  browser has no room. That only makes an unlock slower, so nobody is told. */
let keepsNone = false;
let keeping = false;
let keepAgain = false;

/** Keeps what this browser verified, a moment later and once for all changes
 *  until then. */
function keepVault() {
  if (temporary() || keepsNone) return;
  keepAgain = true;
  if (keeping) return;
  keeping = true;
  void (async () => {
    while (keepAgain) {
      await new Promise((r) => setTimeout(r, 1000));
      keepAgain = false;
      const mine = core;
      if (phase() !== "open" || keepsNone || temporary()) continue;
      try {
        await kept.alone(() => keepOnce(mine));
      } catch {
        if (mine !== core) continue;
        // Half of it is worth nothing, and takes the room of the uploads.
        await dropKept();
        await mine.call("keepFailed").catch(() => {});
      }
    }
    keeping = false;
  })();
}

async function keepOnce(mine: Core) {
  const { vaultId, head } = (await mine.call("vault")) as Vault;
  // A refresh can be ahead of its mark for a moment. The mark comes here again.
  if (((await device.get())?.head ?? 0) < head) return;
  const there = await kept.meta();
  const ours = !!there && there.writer === followed?.writer && there.chunks === followed.chunks;
  if (!ours) {
    // Another tab wrote it. When it knows as much, one copy is enough.
    if (there?.vaultId === vaultId && there.head >= head) return;
    followed = null;
    await mine.call("keepFailed");
  }
  const { ok, data } = await mine.callWith("keepVault");
  if (ok.write === "nothing") return;
  // Locked, signed out or removed meanwhile, here or in another tab.
  if (mine !== core || keepsNone || (await device.get())?.vaultId !== vaultId) return void (followed = null);
  // The bytes are of a later head than the one compared above.
  if (((await mine.call("vault")) as Vault).head !== head) {
    followed = null;
    return void (await mine.call("keepFailed"));
  }
  const next = ok.write === "more" && followed ? { ...followed, chunks: followed.chunks + 1 } : { writer: crypto.randomUUID(), chunks: 1 };
  followed = { writer: next.writer, chunks: next.chunks };
  await kept.write({ vaultId, head, ...followed }, data!);
}

/** Gives the core what this browser kept, before it opens the vault. */
async function giveKept(vaultId: string) {
  followed = null;
  try {
    const all = await kept.read(vaultId);
    if (!all) return await kept.alone(kept.clear);
    for (const c of all.chunks) await core.callWith("keptVault", {}, c);
    followed = all.meta;
  } catch {
    // The core reads the vault from the service.
  }
}

/** Deletes what was kept, and keeps nothing until the next unlock. */
async function dropKept() {
  keepsNone = true;
  followed = null;
  await kept.alone(kept.clear).catch(() => {});
}

/** The service lets this device read nothing any more: it was removed. */
const removed = (e: unknown) => ["grantDenied", "notFound"].includes(codeOf(e));

/** Makes the keys that the next change needs and keeps them first, so that a
 *  change whose answer is lost loses no keys. */
export async function prepareKeys() {
  await made(() => core.call("prepareKeys"), true);
  await keepMark();
}

// -- a change that the service has and the recovery storage does not yet ------------

/** The service still stores the last change; the next one waits for it. */
export const [storing, setStoring] = createSignal(false);
let stored: Promise<void> | undefined;
/** Until the last change is in the recovery storage. A lock ends the wait. */
export function untilStored(): Promise<void> {
  const mine = core;
  return (stored ??= (async () => {
    setStoring(true);
    try {
      for (;;) {
        if (mine !== core) throw new CoreError("locked", "the vault was locked");
        try {
          if (!(await mine.call("saving")).pending) return;
        } catch (e) {
          if ((e as CoreError).kind !== "network") throw e;
        }
        await new Promise((r) => setTimeout(r, 1500));
      }
    } finally {
      setStoring(false);
      stored = undefined;
    }
  })());
}

/** Makes a change, and answers once it is saved. A change that the service
 *  took and still stores is waited for and not made twice; its answer is
 *  then unknown. One that waited for an earlier change is made after it.
 *  With `again` the work may simply run once more. */
export async function made<T>(work: () => Promise<T>, again = false): Promise<T | undefined> {
  for (let tries = 0; ; tries++) {
    try {
      return await work();
    } catch (e) {
      const m = (e as Error).message ?? "";
      const waited = /this one was not made|reservationBusy/.test(m);
      if (tries > 9 || (!waited && !/Saving recovery record/.test(m))) throw e;
      await untilStored();
      await core.call("refresh");
      if (!waited && !again) return undefined;
    }
  }
}

export async function unlock(passphrase: string) {
  const d = (await device.get()) as Device;
  if (!d) {
    // Only shared folders of other people are in this browser.
    await ring.open(core, passphrase);
    setPhase("shares");
    for (const f of ringers) f();
    return;
  }
  let warning: string | undefined;
  await giveKept(d.vaultId);
  try {
    const { ok } = await core.callWith("openVault", { state: d.state, passphrase, ...(d.kit ? { kit: d.kit } : {}) }, d.mark);
    warning = ok.warning;
  } catch (e) {
    if ((e as CoreError).kind === "removed") return void (await erased(d.state));
    if (removed(e)) await dropKept();
    if (UNSOUND.test((e as Error).message) && (await decide(passphrase))) return;
    throw e;
  }
  const { recovery } = (await core.call("vault")) as Vault;
  // Setup ended before a kit was saved: it goes on there, once.
  if (d.kit && recovery === "created" && !SHARED) setPhase("kit");
  else await enter();
  if (warning) setSecurity(warning);
  if (!SHARED) await openRing(passphrase);
}

/** Opens the keys of the shared folders with the own vault. */
async function openRing(passphrase: string) {
  const mine = core;
  try {
    if (await ring.open(core, passphrase)) for (const f of ringers) f();
    if (mine !== core) ring.drop();
  } catch (e) {
    if (mine === core) fail(`The shared folders did not open: ${plain(e)}. Your own files are not affected.`);
  }
}
const ringers = new Set<() => void>();
/** Runs `f` when the shared folders of this browser can open. */
export const onRing = (f: () => void) => void ringers.add(f);

// -- a history that needs a decision of the owner --------------------------------------

export interface Head { revision: number; digest: string }
export interface Way {
  keep: Head;
  hasLast?: boolean;
  revisions?: { revision: number; device: string; label?: string | null; createdAt: number; names: string[] }[];
  abandon: Head[];
  removes?: { device: string; owner: boolean; label: string | null }[];
  refused?: string | null;
  confirm: string;
}
export interface Decision {
  kind: "none" | "lost" | "fork" | "repair";
  owner: boolean;
  last: Head;
  lastVerifiedAt?: number;
  forkPoint?: number;
  bad?: Head & { device?: string; label?: string | null; reason?: string };
  choices?: Way[];
}
export const [decision, setDecision] = createSignal<Decision | null>(null);
/** The passphrase, only while the decision of a locked device is open. */
let decider: string | undefined;

/** The device that decides: the open one, or the sealed one of a locked page. */
async function deciding(): Promise<[Record<string, unknown>, Uint8Array | undefined]> {
  if (decider === undefined) return [{}, undefined];
  const d = (await device.get()) as Device;
  return [{ state: d.state, passphrase: decider }, d.mark];
}

/** Shows what the owner has to decide. Until then nothing of the vault shows.
 *  False when the history needs no decision. */
export async function decide(passphrase?: string, again = false): Promise<boolean> {
  if (!again) decider = passphrase;
  const [who, mark] = await deciding();
  const { ok } = await core.callWith("history", who, mark);
  if (ok.kind === "none") {
    if (!again) decider = undefined;
    return false;
  }
  batch(() => {
    setDecision(ok);
    setPhase("decision");
  });
  return true;
}

/** Looks again whether the service has the missing end back. */
export async function lookAgain() {
  if (decider !== undefined) {
    const pass = decider;
    await unlock(pass);
  } else {
    const { warning } = await core.call("refresh");
    await enter();
    setSecurity(warning ?? "");
  }
  if (phase() !== "decision") forgetDecision();
}
export function forgetDecision() {
  decider = undefined;
  setDecision(null);
}

/** Goes on from one end of the history; the owner typed what it gives up. */
export async function resolve(keep: Head, confirm: string, lost?: Head) {
  let [who, mark] = await deciding();
  const params = { ...who, keep: keep.digest };
  const store = async (m?: Uint8Array) => {
    if (temporary() || !m) return;
    mark = m;
    // The kit stays as it is: the core of a decision does not hold it.
    await device.update({ mark: m, head: keep.revision });
  };
  // The new keys that the decision may need are kept before it is made.
  await store((await core.callWith("prepareDecision", params, mark)).data);
  await core.callWith("resolveHistory", { ...params, confirm, ...(lost ? { lost } : {}) }, decider === undefined ? undefined : mark);
  await store((await core.callWith("sealHead")).data);
  const done = `The vault goes on from revision ${keep.revision}.`;
  if (temporary()) await enter();
  else if (decider !== undefined) await unlock(decider);
  // A frame opens its folder anew, with the keys of the page around it.
  else if (SHARED) return location.reload();
  else {
    await lock();
    return void setParting(`${done} Unlock it to go on.`);
  }
  forgetDecision();
  setSecurity("");
  say(done);
}

export async function enter() {
  const v = (await core.call("vault")) as Vault;
  batch(() => {
    setParting("");
    setFolderId(v.root);
    setView("files");
    setPhase("open");
    took(v);
  });
  history.replaceState(here(), "");
  keepStorage();
  await loadInterrupted(v.vaultId).catch(() => {});
  keepsNone = false;
  await Promise.all([keepMarkOrSay(), loadFolder(), loadCoverage()]);
  void loadAsks();
  void loadFetches();
  void cleanDaily();
  // Another device may wait for keys that it did not get.
  if (v.owner) void core.call("sendKeys").catch(() => {});
}

/** Keeps this browser only while its tab is open. */
export async function enterForNow() {
  setTemporary(true);
  core.post({ t: "keepNothing" });
  await enter();
}

/** Reads the requests of new devices, beside the core. */
export async function loadAsks() {
  if (!vault()?.owner || offline()) return;
  try {
    const now: Ask[] = (await core.call("pairings")).pairings;
    // The same requests keep their rows, and with them the focus.
    if (now.map((a) => a.request).join() !== asks().map((a) => a.request).join()) setAsks(now);
  } catch (e) {
    note(e);
  }
}

/** Reads the downloads of the server, and finishes those that have arrived.
 *  It reads again soon while something moves. */
let fetchTimer = 0;
export async function loadFetches() {
  clearTimeout(fetchTimer);
  const c = core;
  const alive = () => c === core && phase() === "open" && !!vault()?.contribute;
  if (!alive()) return;
  if (!offline()) {
    try {
      const r = await core.fetches();
      if (!alive()) return;
      setFetches({ able: r.able, unzips: r.unzips });
      // The rows stay, and with them the focus.
      setFetches("list", reconcile(r.fetches, { key: "id" }));
    } catch (e) {
      if (!alive()) return;
      note(e);
    }
  }
  clearTimeout(fetchTimer);
  const moves = fetches.list.some((f) => f.state !== "failed" && !f.stuck);
  fetchTimer = window.setTimeout(() => void loadFetches(), moves ? 3000 : 60_000);
}

/** Once a day an owner browser plans what is due: the trash after its 30
 *  days, and what was deleted for good. */
async function cleanDaily() {
  const v = vault();
  // A history that cannot be trusted takes no change.
  if (!v?.owner || offline() || security() || phase() !== "open") return;
  const at = `cleanup-${v.vaultId}`;
  if (Date.now() - (Number(localStorage.getItem(at)) || 0) < 86_400_000) return;
  localStorage.setItem(at, String(Date.now()));
  try {
    const o = await core.call("cleanupOutlook", { daily: true });
    if (o.expired || o.versions || o.objects) await change("planCleanup", { daily: true });
  } catch (e) {
    localStorage.removeItem(at);
    note(e);
  }
}
setInterval(() => void cleanDaily(), 3_600_000);

/** Locks: the worker ends, and everything decrypted goes with it. */
export async function lock() {
  // A frame has no page to go back to: the one around it takes it away.
  if (above) return above.leave("Lock");
  ring.drop();
  core.end();
  wire(new Core());
  seen.clear();
  places.clear();
  setSought("");
  batch(() => {
    searchAgain("");
    setCameFrom("");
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
    setMessages([]);
    setAsks([]);
    setFetches({ able: false, list: [] });
    setProblem("");
    setParting("");
    setExpired(false);
    setAnnounced("");
    setForgotten(0);
    setCoverage(null);
    setSecurity("");
    setDecision(null);
    setTemporary(false);
    setFirstSight(null);
    setStoring(false);
    setPhase("loading");
  });
  decider = undefined;
  for (const l of lockers) l();
  try {
    if (await connect()) await proceed();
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

/** Deletes the keys of this browser and everything that it kept. */
async function erase() {
  if ("caches" in window) await caches.delete(SHELF).catch(() => false);
  await device.forget();
  if (!SHARED) tabs?.postMessage("keep nothing");
  await dropKept();
  if (!SHARED) await lock();
}
/** The cache of the encrypted previews of this vault. */
const SHELF = named("sealed-previews");

/** The verified history says that an owner device removed this browser, so
 *  its keys and caches go. The core never says so on the word of the service
 *  alone. */
let erasing: Promise<void> | null = null;
export function erased(state?: string) {
  if (above) {
    const name = vault() ? title() : "a shared folder";
    return (erasing ??= erase().then(() => above!.gone(SHARED, `This browser was removed from ${name}. Its keys and cached data of that folder were deleted here. Your other files are not affected.`)));
  }
  const mine = vault()?.deviceId;
  const go = async () => {
    // Another tab may have joined this browser anew. Those keys stay.
    const d = temporary() ? undefined : await device.get();
    const ours = d && (state ? d.state === state : !d.deviceId || d.deviceId === mine);
    await (ours ? erase() : lock());
  };
  return (erasing ??= go()
    .then(() => void setParting("A device with full access removed this browser from the vault. Its keys and cached data were deleted here."))
    .finally(() => (erasing = null)));
}

export async function forgetDevice() {
  const name = vault()?.label ?? (await device.get())?.label;
  if (above) {
    const folder = vault() ? title() : "the shared folder";
    await erase();
    return above.gone(SHARED, `This browser forgot the keys of ${folder}. ${vault()?.person ? "Tell its owner to remove this device." : `Also remove ${name} there on another device with full access.`}`);
  }
  await erase();
  setParting(`This browser forgot its keys. Also remove ${name} in Devices on a device with full access; until then it stays in the list.`);
}

/** Without the passphrase nothing here opens again, so everything goes: the
 *  own vault and the shared folders. */
export async function forgetBrowser() {
  const name = (await device.get())?.label;
  if ("caches" in window) for (const c of await caches.keys()) if (c.startsWith("sealed-previews")) await caches.delete(c).catch(() => false);
  await device.forgetAll();
  tabs?.postMessage("keep nothing");
  await dropKept();
  await kept.clearAll().catch(() => {});
  await lock();
  setParting(`This browser forgot its keys. Also remove ${name ?? "it"} in Devices on a device with full access; until then it stays in the list. Each shared folder has a list of its own.`);
}

/** The encrypted previews that this browser keeps, and their size. */
export async function cachedPreviews(): Promise<{ count: number; bytes: number }> {
  if (!("caches" in window) || !(await caches.has(SHELF))) return { count: 0, bytes: 0 };
  const all = await (await caches.open(SHELF)).matchAll();
  let bytes = 0;
  for (const r of all) bytes += (await r.blob()).size;
  return { count: all.length, bytes };
}
export async function clearPreviews() {
  // The worker holds this cache open, so its entries go and it stays.
  const c = await caches.open(SHELF);
  await Promise.all((await c.keys()).map((k) => c.delete(k)));
}

// -- reading ----------------------------------------------------------------------------

/** Where each folder was scrolled and which item had the focus. */
export const places = new Map<string, { top: number; item?: string }>();
/** An item to show once its folder is open. */
export const [sought, setSought] = createSignal("");
/** Folders as last read, shown at once while they are read again. */
const seen = new Map<string, Folder>();
export const known = (id: string) => seen.get(id);
/** Reads a folder that shows beside the open one. */
export async function look(id: string): Promise<Folder | undefined> {
  const f = (await core.call("folder", { id }).catch(() => undefined)) as Folder | undefined;
  if (f && vault()) seen.set(id, f);
  return f;
}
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
  /** Results of a search that an item was opened from, by their number. */
  search?: number;
}
/** The words of those searches. They stay in the memory of this page. */
let searches: { query: string; hit: string }[] = [];
/** A search to show again, counted so that the same one counts twice. */
export const [again, setAgain] = createSignal({ query: "", hit: "", n: 0 });
export const searchAgain = (query: string, hit = "") => setAgain((a) => ({ query, hit, n: a.n + 1 }));
/** The search whose match was opened: the path leads back to it. */
export const [cameFrom, setCameFrom] = createSignal("");
/** The search was ended by hand, so Back does not bring it here. */
export function endedSearch() {
  if (history.state?.search !== undefined) history.replaceState({ ...history.state, search: undefined }, "");
}
const here = (): Place => ({ view: view(), folder: folderId() });
const same = (s: Place | null) => s?.view === view() && s.folder === folderId();
function went() {
  if (!same(history.state) || history.state.search !== undefined) history.pushState(here(), "");
}
addEventListener("popstate", (e: PopStateEvent) => {
  const to = e.state as Place | null;
  if (phase() !== "open" || !to?.view || (same(to) && to.search === undefined)) return;
  if (to.folder !== folderId()) void showFolder(to.folder);
  setView(to.view);
  setCameFrom("");
  const was = to.search === undefined ? undefined : searches[to.search];
  searchAgain(was?.query ?? "", was?.hit);
  // Back in a frame that was put away brings it to the front.
  onBack();
});
let onBack: () => void = () => above?.show(SHARED);
export const setOnBack = (f: () => void) => void (onBack = f);

/** A search that begins on another surface goes on in the files. */
export function searchFrom(query: string) {
  setCameFrom("");
  setView("files");
  went();
  searchAgain(query);
}

export function go(to: View) {
  setCameFrom("");
  searchAgain("");
  setView(to);
  went();
}

/** From an item that was opened out of the results, with that one selected. */
export const backToResults = () => searchAgain(cameFrom(), searches.findLast((x) => x.query === cameFrom())?.hit ?? "");

/** `keep` leaves the folder scrolled as it was, and `from` is the search
 *  that found it. */
export function openFolder(id: string, item = "", how: { keep?: boolean; from?: string; hit?: string } = {}) {
  setSought(item);
  if (how.from) {
    history.replaceState({ ...history.state, search: searches.push({ query: how.from, hit: how.hit ?? item }) - 1 }, "");
    setCameFrom(how.from);
  } else if (id === vault()?.root) setCameFrom("");
  searchAgain("");
  // Going there anew begins at the top; Back returns to the place.
  if (!how.keep) places.delete(id);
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
  if (!wanted.size || factTimer || !vault()) return;
  factTimer = window.setTimeout(async () => {
    const ids = [...wanted].slice(0, 60);
    wanted = new Set([...wanted].slice(60));
    try {
      const got = (await core.call("facts", { ids })) as Record<string, Facts & { version?: string }>;
      setFacts(
        produce((f) => {
          for (const [id, { version, ...v }] of Object.entries(got)) f[key({ id, version: version! })] = v;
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
    // The vault as it was before a revision that nobody can trust. An answer
    // without a warning goes on from everything that this browser verified.
    if (security() && !r.warning)
      fail(`The history of the vault ${UNCHECKED.test(security()) ? "could not be checked for a while and was checked now" : "was not whole for a while and is again"}. If that repeats, ask the operator of the service.`);
    setSecurity(r.warning ?? "");
    if (r.verifiedAt) setVerifiedAt(r.verifiedAt);
    if (r.changed) await changed();
    void loadAsks();
  } catch (e) {
    note(e);
    if (removed(e)) void dropKept();
    await unchecked().catch(() => {});
  } finally {
    refreshing = false;
  }
}

const UNCHECKED = /could not be checked/;
/** The history could not be read. After a day of that, and when the service
 *  answers something else, it may hold changes back: a security warning. */
async function unchecked() {
  if (!vault()) return;
  // Without this an open page asks for nothing else.
  if (Date.now() / 1000 - verifiedAt() > 86_400) await loadCoverage();
  took(await core.call("vault"));
}
function took(v: Vault) {
  if (phase() !== "open") return;
  setVault(v);
  setVerifiedAt(v.verifiedAt);
  if (v.historyWarning) setSecurity(v.historyWarning);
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
  // The mark waits for nothing: a page that closes now must know this head.
  await Promise.all([
    keepMarkOrSay(),
    loadFolder(),
    loadCoverage(),
    core.call("vault").then(took),
  ]);
}

/** One signed change, then the new state. The answer is missing when the
 *  service took a while to store the change. */
export async function change(op: string, params: Record<string, unknown>, again = false) {
  const r = await made(() => core.call(op, params), again);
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
    await made(work);
    // Saved means that this browser would also notice if it got lost.
    if (vault()) await keepMarkOrSay();
  } catch (e) {
    ok = false;
    if (vault()) {
      note(e);
      fail(plain(e));
    }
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

/** How many finished transfers the list no longer holds. */
export const [forgotten, setForgotten] = createSignal(0);
const KEPT = 500;
/** Finished jobs in the order in which they ended. */
let finishedIds: string[] = [];
function keepSome(id: string) {
  finishedIds.push(id);
  // Some at a time: each time costs a look at the whole list.
  if (finishedIds.length < KEPT + 100) return;
  const old = finishedIds.splice(0, finishedIds.length - KEPT).filter((k) => jobs[k]);
  dismiss(old);
  setForgotten((n) => n + old.length);
}

/** The uploads that are not in their folder yet, by that folder. */
export const arriving = createRoot(() =>
  createMemo(() => {
    const m = new Map<string, Job[]>();
    for (const j of Object.values(jobs)) {
      if (j.direction !== "upload" || ["complete", "canceled"].includes(j.state)) continue;
      const l = m.get(j.folder);
      if (l) l.push(j);
      else m.set(j.folder, [j]);
    }
    return m;
  }),
);

/** What a screen reader hears about transfers: each problem at once, and
 *  what ended well together, at most every five seconds. */
export const [announced, setAnnounced] = createSignal("");
let fine: Job[] = [];
let fineTimer = 0;
function ended(before: Job["state"] | undefined, j: Job) {
  if (before === j.state) return;
  if (j.state === "failed" || j.state === "blocked") setAnnounced(`${j.name}: the ${j.direction} ${j.state === "failed" ? "failed" : "needs you"}. ${j.reason}`);
  if (j.state !== "complete") return;
  fine.push({ ...j });
  keepSome(j.id);
  fineTimer ||= window.setTimeout(() => {
    fineTimer = 0;
    const l = fine;
    fine = [];
    if (phase() === "open") setAnnounced(l.length === 1 ? `${l[0].name}: the ${l[0].direction} is complete.` : `${l.length} transfers are complete.`);
  }, 5000);
}

/** Uploads that are in the vault and not in the mark of this browser yet.
 *  Those that end together share one writing. */
let landed: Job[] = [];
async function land(job: Job) {
  landed.push(job);
  if (landed.length > 1) return;
  const mine = core;
  // Messages that are here already join.
  await new Promise((r) => setTimeout(r));
  while (landed.length && mine === core) {
    const some = landed.slice();
    await keepMarkOrSay();
    if (mine !== core) break;
    batch(() => some.forEach(showJob));
    const beside = some.filter((j) => j.conflict);
    if (beside.length === 1) say(`Another device changed ${beside[0].name} too. Yours is beside it as ${beside[0].conflict}.`);
    else if (beside.length) say(`Another device changed ${beside.length} of these files too. Yours are beside them, each marked as a conflict.`);
    landed = landed.slice(some.length);
  }
  if (mine === core) landed = [];
}

function showJob(job: Job) {
  const before = jobs[job.id]?.state;
  setJobs(job.id, reconcile(job));
  ended(before, job);
  if (job.state === "blocked" && job.reason === SESSION_OVER) setExpired(true);
  if (["complete", "canceled"].includes(job.state)) files.delete(job.id);
}

function wire(c: Core) {
  core = c;
  landed = [];
  steps = [];
  searches = [];
  c.listen((m) => {
    if (m.t === "job") {
      // Complete means that this browser would also notice if it got lost.
      if (m.job.state === "complete" && m.job.direction === "upload") void land(m.job);
      else showJob(m.job);
    } else if (m.t === "saved") {
      if (m.data) void savedUploads.progress(m.job, m.data).catch(() => {});
      else forget([m.job]);
    } else if (m.t === "previews") setRemade(m.version, (n) => (n ?? 0) + 1);
    else if (m.t === "index") setIndexing(m.state);
    else if (m.t === "fetched") {
      say(`${m.name} is in the vault${m.files > 1 ? `, with ${plural(m.files, "file")}` : ""}.`);
      void loadFetches();
    } else if (m.t === "changed") uploaded();
  });
  c.onSlow = setSlow;
  c.post({ t: "limit", bytesPerSecond: limit() });
  if (SHARED) c.post({ t: "shelf", name: SHELF });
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
  seen?: Seen;
}

const jobOf = (u: { file: File; target: string; name: string }, batchId: string, jobId = id()): Job => ({
  id: jobId, batch: batchId, direction: "upload", name: u.name, folder: u.target, state: "queued",
  reason: "", size: u.file.size, done: 0, retried: 0, retries: 0, speed: 0,
});

/** Files that are written down at once. */
const NOTED = 200;

/** What is free in the vault, or nothing when the service does not say. */
export const free = () => {
  const u = coverage()?.usage;
  return u && Math.max(0, u.quotaBytes - u.usedBytes - u.reservedBytes);
};
/** Why files do not fit, before anything is sent; empty when they do. */
export async function tooMuch(files: File[]): Promise<string> {
  await loadCoverage();
  // Those in the queue have a reservation only once they start.
  const waiting = Object.values(jobs).reduce((n, j) => n + (j.direction === "upload" && j.state === "queued" ? j.size : 0), 0);
  const all = files.reduce((n, f) => n + f.size, 0);
  const left = free();
  if (left === undefined || all + waiting <= left) return "";
  return `Nothing was uploaded: ${files.length === 1 ? `${files[0].name} needs` : `${plural(files.length, "file")} need`} ${size(all)}, and the vault has ${size(Math.max(0, left - waiting))} free.`;
}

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
      name: job.name, folder: u.target, path: u.path, collision: u.collision, seen: u.seen, size: u.file.size, mtimeMs: u.file.lastModified,
    }));
    if (!temporary()) void core
      .call<{ sealed: string[] }>("sealNotes", { notes })
      .then(({ sealed }) => savedUploads.add(some.map(({ job }, n) => ({ job: job.id, vaultId, note: sealed[n] }))))
      .catch(() => {});
    // The worker answers in order: the note comes before the upload ends.
    for (const { u, job } of some) core.upload(job, u.file, u.target, u.collision, undefined, u.seen);
  }
}

async function loadInterrupted(vaultId: string) {
  if (temporary()) return;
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
      if (u.note || !u.data) return [{ job: u.job, folder: "", path: [], collision: "ask", size: 0, mtimeMs: 0, unreadable: true }];
      return [{ job: u.job, folder: "", path: [], collision: "ask", size: u.size ?? 0, mtimeMs: u.mtimeMs ?? 0, data: u.data }];
    }),
  );
}

/** Whether a chosen file is the one that was interrupted. */
const matches = (u: Interrupted, f: File) =>
  !u.unreadable && u.size === f.size && u.mtimeMs === f.lastModified && (!u.name || u.name === f.name);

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
  enqueue(anew.map(({ u, file }) => ({ file, path: u.path, target: u.folder, collision: u.collision, seen: u.seen })), batchId, anew.map((x) => x.u.job));
  for (const { u, file } of go) {
    if (!u.data) continue;
    const job = jobOf({ file, target: u.folder, name: u.name ?? file.name }, batchId, u.job);
    files.set(job.id, file);
    setJobs(job.id, job);
    core.upload(job, file, u.folder, u.collision, u.data, u.seen);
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

/** Runs a download as one job. */
async function downloading(name: string, work: (to: Parameters<typeof streams.download>[3]) => Promise<void>) {
  const job: Job = {
    id: id(), batch: id(), direction: "download", name, folder: "", state: "preparing",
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
  const failed = (e: unknown) => set({ state: "failed", reason: plain(e), error: (e as Error).message });
  try {
    await work({
      onPlan: (plan) => set({ size: plan.size, name: plan.name }),
      onPart: (_, bytes) => {
        const done = (jobs[job.id]?.done ?? 0) + bytes;
        set({ done, state: "transferring", speed: done / ((performance.now() - started) / 1000) });
      },
      onEnd: (error) => (error ? failed(new Error(error)) : set({ state: "complete", reason: "Verified against the whole-file digest." })),
    });
  } catch (e) {
    note(e);
    failed(e);
  }
}

export const download = (e: { id: string; name: string }, version?: string) =>
  downloading(e.name, (to) => streams.download(core, e.id, version, to));

/** One file as it is; a folder or several items as one ZIP file. */
export function downloadItems(list: Entry[]) {
  if (list.length === 1 && list[0].kind === "file") return download(list[0]);
  const name = list.length === 1 ? `${list[0].name}.zip` : `${list[0].name} and ${list.length - 1} more.zip`;
  return downloading(name, (to) => streams.downloadAll(core, list.map((e) => e.id), name, to));
}

export const active = () =>
  Object.values(jobs).filter((j) => !["complete", "canceled", "failed"].includes(j.state));

/** Clears what ended well. A failure stays until the owner dismisses it. */
export function clearFinished() {
  setForgotten(0);
  finishedIds = [];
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
addEventListener("online", () => (void refresh(), void loadFetches()));
addEventListener("offline", () => setOffline(true));
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible") void refresh(), void loadFetches();
});
/** Keys that are nowhere else than in this page, such as those of a vault
 *  that is being made: closing the tab now would lose them. */
let holding = 0;
export async function hold<T>(work: () => Promise<T>): Promise<T> {
  holding++;
  try {
    return await work();
  } finally {
    holding--;
  }
}
/** The same for as long as a step of the setup shows. */
export function holdHere() {
  holding++;
  onCleanup(() => holding--);
}
addEventListener("beforeunload", (e) => {
  if (holding || (phase() === "open" && mine())) e.preventDefault();
});

// -- what the other pages of this browser may ask of this one --------------------------

/** Whether the person read that the owner's recovery covers what they add. */
const [told, setTold] = createSignal(true);
/** The question about it waits for an answer. */
export const [telling, setTelling] = createSignal<((yes: boolean) => void) | null>(null);
export async function mayAdd(): Promise<boolean> {
  if (!vault()?.person || told()) return true;
  if ((await device.get())?.told) return setTold(true);
  const yes = await new Promise<boolean>((done) => setTelling(() => done));
  setTelling(null);
  if (yes) {
    await device.update({ told: true });
    setTold(true);
  }
  return yes;
}

/** Sends one file through the queue and waits until it is in the vault. */
function put(file: File, folder: string, collision: "ask" | "newVersion" = "ask", expects?: string): Promise<Job> {
  const job = jobOf({ file, target: folder, name: file.name }, id());
  const c = core;
  setJobs(job.id, job);
  return new Promise((done, no) => {
    const end = (f: () => void) => (stop(), off(), f());
    const off = onLock(() => end(() => no(new CoreError("locked", "the vault was locked"))));
    const stop = c.listen((m) => {
      if (m.t !== "job" || m.job.id !== job.id) return;
      const { state, reason } = m.job;
      if (state === "complete") end(() => done(m.job));
      else if (state === "failed" || state === "canceled" || (state === "blocked" && reason !== SESSION_OVER)) {
        if (state === "blocked") c.post({ t: "cancel", job: job.id });
        end(() => no(new Error(state === "canceled" ? "the upload was canceled" : reason)));
      }
    });
    c.upload(job, file, folder, collision, undefined, expects ? { expects } : undefined);
  });
}

/** Until the vault of this page is open. */
async function ready() {
  for (;;) {
    if (phase() === "open") return;
    if (["shut", "unreachable", "updated", "signin", "decision"].includes(phase())) throw new Error(problem() || "the folder does not open; look at it first");
    await new Promise((r) => setTimeout(r, 100));
  }
}

offer({
  core: () => core, vault, title, ready, unfinished: mine, names: () => active().map((j) => j.name), working: works,
  change, made, keepMark: keepMarkOrSay, put, mayAdd,
});
if (SHARED) setTold(false);
