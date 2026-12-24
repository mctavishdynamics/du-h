// The shared folders of this browser, in the page of the own files: which
// there are, their frames, joining and making one, and their recovery keys,
// which are files in the own vault.

import { batch, createSignal } from "solid-js";
import { Core } from "../core/client";
import { device } from "../core/device";
import { SHARED } from "../core/place";
import * as ring from "../core/ring";
import type { Entry, Folder, Vault } from "../core/types";
import { plain } from "./format";
import { above, OWN, portOf, serve, type Gain, type Host, type Move, type Port, type Row } from "./port";
import {
  change, core, coverage, fail, hold, leave, lock, onLock, onRing, say, session, setFramed, setOnBack, signOut, title, touch, vault,
} from "./store";
import * as moves from "./moves";

/** The folder of the own vault with the recovery keys of the shared ones. */
export const KITS = "Recovery keys of shared folders";

export const [rows, setRows] = createSignal<Row[]>(above?.rows() ?? []);
export const [moving, setMoving] = createSignal<Move[]>(above?.moves() ?? []);
/** The shared folder in front; null for the own files. */
export const [shown, setShown] = createSignal<string | null>(null);
/** Those whose frame is in the page. */
export const [frames, setFrames] = createSignal<string[]>([]);
/** Whether the shared folders of this browser are open to the page. */
export const [unlocked, setUnlocked] = createSignal(false);
/** What the own files are called, for the way back; null without them. */
export const own = () => (above ? above.own() : vault() ? title() : null);

const elements = new Map<string, HTMLIFrameElement>();
export const frame = (id: string, f: HTMLIFrameElement) => void elements.set(id, f);

const watchers = new Set<() => void>();
const spread = () => watchers.forEach((f) => f());
const patch = (id: string, p: Partial<Row>) => (setRows((l) => l.map((r) => (r.vaultId === id ? { ...r, ...p } : r))), spread());

/** The page of a vault: this one for the own files, else the frame of the
 *  folder, which is opened when it is not there yet. */
export async function port(id: string): Promise<Port> {
  if (id === OWN) {
    if (!vault()) throw new Error("your own files are not open");
    return own_;
  }
  if (!rows().some((r) => r.vaultId === id)) throw new Error("this browser has no key of that shared folder");
  setFrames((l) => (l.includes(id) ? l : [...l, id]));
  for (let i = 0; i < 600; i++) {
    const p = portOf(elements.get(id));
    if (p) return await p.ready(), p;
    if (!frames().includes(id)) break;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error("the shared folder does not open");
}
const own_: Port = (window as unknown as { drivePort: Port }).drivePort;

export function show(id: string | null) {
  if (above) return above.show(id);
  batch(() => {
    if (id) setFrames((l) => (l.includes(id) ? l : [...l, id]));
    setShown(id);
  });
  setTimeout(() => (id ? elements.get(id)?.contentWindow : window)?.focus());
}

// -- the list -----------------------------------------------------------------------

/** Reads which shared folders this browser has keys of. */
async function load() {
  const list: Row[] = [];
  for (const id of await device.shared()) {
    const d = await device.get(id);
    const name = d?.title ? await ring.openText(core, d.title).catch(() => "") : "";
    list.push({ vaultId: id, name: name || `Shared folder ${id.slice(0, 8)}`, open: false });
  }
  if (!ring.held()) return;
  batch(() => {
    setRows(list.sort((a, b) => a.name.localeCompare(b.name)));
    setUnlocked(true);
  });
  spread();
  void moves.goOn();
}

/** What a folder said about itself. Its name is kept sealed. */
function tell(id: string, what: { name?: string; needs?: string }) {
  const before = rows().find((r) => r.vaultId === id);
  if (!before) return;
  patch(id, { open: true, needs: what.needs, ...(what.name ? { name: what.name } : {}), writable: portOf(elements.get(id))?.vault()?.contribute });
  if (what.name && what.name !== before.name)
    void ring.sealText(core, what.name).then((title) => ring.held() && device.updateOf(id, { title })).catch(() => {});
}

/** This browser lost its place in one folder. Everything else stays. */
function gone(id: string, text: string) {
  elements.delete(id);
  batch(() => {
    setFrames((l) => l.filter((x) => x !== id));
    setRows((l) => l.filter((r) => r.vaultId !== id));
    if (shown() === id) setShown(null);
  });
  spread();
  say(text);
}

// -- making and joining ----------------------------------------------------------------

/** Whether the unlock passphrase is needed before the first shared folder. */
export const needsPassphrase = () => !ring.held();

/** Makes the secret for the first shared folder. The passphrase is that of
 *  the own vault, or a new one where there is none. */
export async function prepareRing(passphrase: string) {
  if (ring.held()) return;
  const d = await device.get();
  if (d) {
    const fits = await core.call("checkPassphrase", { state: d.state, passphrase }).then(() => true, () => false);
    if (!fits) throw new Error("This is not the unlock passphrase of this browser.");
  }
  await ring.make(core, passphrase);
  setUnlocked(true);
}

/** Keeps the device of a further core in this browser, and shows it. */
async function keep(c: Core, name: string) {
  const v = (await c.call("vault")) as Vault;
  const { state } = await c.call("sealState", ring.withSecret());
  const mark = await c.callWith("sealHead");
  const { kit } = await c.call("sealKit");
  const label = v.name ?? name;
  await device.put({
    vaultId: v.vaultId, deviceId: v.deviceId, label: v.label, state, mark: mark.data, head: mark.ok.head, kit: kit ?? undefined,
    ...(label ? { title: await ring.sealText(core, label) } : {}),
  }, undefined, v.vaultId);
  setRows((l) => [...l.filter((r) => r.vaultId !== v.vaultId), { vaultId: v.vaultId, name: label || `Shared folder ${v.vaultId.slice(0, 8)}`, open: false }].sort((a, b) => a.name.localeCompare(b.name)));
  spread();
  return v.vaultId;
}

/** Makes an empty shared folder and answers with its vault. Its recovery key
 *  goes into the own vault as soon as the folder is open. */
export async function create(name: string): Promise<string> {
  if (!vault()?.contribute) throw new Error("This browser may not write to your own vault, where the recovery key of the folder belongs.");
  const label = vault()!.label;
  const c = new Core();
  try {
    await c.call("connect", session());
    return await hold(async () => {
      const { pending } = await c.call("createVault", { label, shared: true });
      const id = await keep(c, name);
      while (pending && (await c.call("saving")).pending) await new Promise((r) => setTimeout(r, 1500));
      // It works without the name, which its People page can give later.
      await c.call("nameVault", { name }).then(async () => {
        // It lies in the same storage, so what the owner agreed to for the own
        // vault holds for it. Without this the storage page asks.
        const own = await core.call("profile").catch(() => null);
        if (own?.profile && own.agreed) await c.call("setProfile", { profile: own.profile, agree: true }).catch(() => {});
        const mark = await c.callWith("sealHead");
        await device.updateOf(id, { mark: mark.data, head: mark.ok.head });
      }).catch(() => {});
      return id;
    });
  } finally {
    c.end();
  }
}

export interface Offer { vaultId: string; role: string }
/** The shared folders of the account that this browser has no keys of. */
export async function offers(): Promise<Offer[]> {
  const { shared } = await core.call<{ shared: Offer[] }>("memberships");
  const here = new Set(await device.shared());
  return shared.filter((o) => !here.has(o.vaultId));
}

export interface Joining {
  fingerprint: string;
  /** Ends when an owner device approved; the answer is the vault. */
  done: Promise<string>;
  stop: () => void;
}
/** Asks to join. The owner has to type the code that this browser shows. */
export async function join(from: { code: string } | Offer, label: string): Promise<Joining> {
  const c = new Core();
  try {
    await c.call("connect", session());
    const o: Offer = "code" in from ? await c.call("acceptInvitation", { code: from.code }) : from;
    const asked = await c.call("pair", { label, vaultId: o.vaultId, role: o.role, owner: o.role === "owner" });
    const wait = async () => {
      try {
        for (;;) {
          await new Promise((r) => setTimeout(r, 2000));
          const r = await c.call("pairStatus");
          if (r.state === "pending") continue;
          if (r.state !== "paired") throw new Error(r.state === "rejected" ? "The owner rejected this browser." : "The request expired. Ask again.");
          return await hold(() => keep(c, ""));
        }
      } finally {
        c.end();
      }
    };
    return { fingerprint: asked.fingerprint, done: wait(), stop: () => c.end() };
  } catch (e) {
    c.end();
    throw e;
  }
}

// -- the recovery keys in the own vault ---------------------------------------------------

const mark = (id: string, epoch: number) => `(${id.slice(0, 12)}, key ${epoch}).kit`;

async function kitFiles(): Promise<{ folder?: string; files: Entry[] }> {
  await core.call("refresh");
  const top = (await core.call("folder", { id: vault()!.root })) as Folder;
  const folder = top.entries.find((e) => e.kind === "folder" && e.name === KITS)?.id;
  return { folder, files: folder ? ((await core.call("folder", { id: folder })) as Folder).entries : [] };
}

/** Reads a small file of the own vault from the service. */
async function readText(e: Entry): Promise<string> {
  const plan = await core.call("readPlan", { id: e.id });
  let text = "";
  const words = new TextDecoder();
  for (let i = 0; i < plan.segments.length; i++) text += words.decode(await core.segment(e.id, plan.version, i), { stream: true });
  return text + words.decode();
}

function needOwn() {
  if (!vault()) throw new Error("your own vault has to be open: it keeps the recovery key of the folder");
  if (!vault()!.contribute) throw new Error("this browser may not write to your own vault, which keeps the recovery key of the folder");
}

/** Stores a kit unless it is there, and gives back what the vault holds. */
async function storeKit(p: Port, epoch: number, text: string): Promise<string> {
  needOwn();
  const id = p.vault()!.vaultId;
  const find = async () => {
    const k = await kitFiles();
    return { ...k, file: k.files.find((e) => e.kind === "file" && e.name.endsWith(mark(id, epoch))) };
  };
  let k = await find();
  if (!k.file) {
    const folder = k.folder ?? (await change("newFolders", { id: vault()!.root, paths: [[KITS]] }, true)).folders[0].id;
    if (!folder) throw new Error(`the folder ${KITS} could not be made in your own vault`);
    await own_.put(new File([text], `${p.title()} ${mark(id, epoch)}`), folder);
    k = await find();
    if (!k.file) throw new Error("the recovery key was not stored in your own vault");
  }
  return readText(k.file);
}

/** Puts the recovery key of a folder into the own vault and proves the file
 *  there. Until then nobody is invited. */
async function keepKit(id: string) {
  const p = await port(id);
  const v = p.vault()!;
  if (v.recovery === "recovery-ready" || !v.owner || v.person) return;
  needOwn();
  let kit: string;
  if ((await p.core().call("sealKit")).kit) kit = await storeKit(p, v.recoveryEpoch, (await p.core().call("exportKit")).text);
  else {
    // Another device of the owner put it there.
    const f = (await kitFiles()).files.find((e) => e.name.endsWith(mark(id, v.recoveryEpoch)));
    if (!f) throw new Error("the recovery key of this folder is not in your own vault; make a new one");
    kit = await readText(f);
  }
  await p.made(() => p.core().call("verifyKit", { kit }), true);
  await p.keepMark();
  await p.change("refresh", {});
}

/** Gives a folder a new recovery key. The new kit is in the own vault before
 *  the key counts, and the earlier one stays. It goes on where it stopped. */
async function newKey(id: string, progress: (left: number) => void) {
  const p = await port(id);
  const c = p.core();
  needOwn();
  let kit: string;
  if ((await c.call("recoveryKey")).step === "cover") {
    const epoch = (e: Entry) => Number(new RegExp(`\\(${id.slice(0, 12)}, key (\\d+)\\)\\.kit$`).exec(e.name)?.[1] ?? 0);
    const f = (await kitFiles()).files.sort((a, b) => epoch(b) - epoch(a))[0];
    if (!f || !epoch(f)) throw new Error("the new recovery key is not in your own vault; go on from the device that made it");
    kit = await readText(f);
  } else {
    const at = coverage()?.targets.map((t) => t.location) ?? [];
    const made = await c.call("beginRecoveryKey", { locations: at });
    await p.keepMark();
    kit = await storeKit(p, made.epoch, made.text);
    await c.call("testRecoveryKey", { kit });
    await p.keepMark();
  }
  for (let left = 1; left; ) {
    left = (await p.made(() => c.call("continueRecoveryKey", { limit: 50 }), true)).outstanding;
    await p.keepMark();
    progress(left);
  }
  await p.made(() => c.call("prepareKeys"), true);
  await p.keepMark();
  await p.made(() => c.call("finishRecoveryKey", { kit }), true);
  await p.keepMark();
  await p.change("refresh", {});
}

// -- the page and its frames ------------------------------------------------------------------

const each = () => frames().flatMap((id) => portOf(elements.get(id)) ?? []);
const others = () => moving().filter((m) => m.state === "moving");

if (!SHARED) {
  const host: Host = {
    secret: ring.held,
    own,
    rows, moves: moving,
    watch: (f) => (watchers.add(f), () => watchers.delete(f)),
    show, touch,
    leave: (how) => (how === "Sign out" ? signOut() : leave(lock)),
    tell, gone, keepKit, newKey,
    audience: moves.audience, move: moves.start, again: moves.again, giveUp: moves.giveUp,
  };
  serve(host);
  setFramed({
    working: () => others().length > 0 || each().some((p) => p.working()),
    unfinished: () => others().length + each().reduce((n, p) => n + p.unfinished(), 0),
    names: () => [...others().map((m) => m.title), ...each().flatMap((p) => p.names())],
  });
  setOnBack(() => show(null));
  onRing(() => void load().catch((e) => fail(plain(e))));
  onLock(() => {
    elements.clear();
    batch(() => {
      setRows([]);
      setFrames([]);
      setShown(null);
      setMoving([]);
      setUnlocked(false);
    });
  });
} else if (above) {
  const stop = above.watch(() => batch(() => (setRows(above!.rows()), setMoving(above!.moves()))));
  addEventListener("pagehide", stop);
}

export const setMoves = (f: (l: Move[]) => Move[]) => (setMoving(f), spread());
export const people = (list: Gain[]) => {
  const word = (g: Gain) => `${g.name} ${g.role === "read" ? "(can look)" : g.role === "contribute" ? "(can change)" : g.role === "owner" ? "" : "(can manage)"}`.trim();
  return list.map(word).join(", ");
};
