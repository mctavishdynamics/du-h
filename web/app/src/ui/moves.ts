// Moves between two vaults of this browser. Each file is read and verified
// here, goes through the ordinary queue of the other vault under its keys, is
// read back there, and only then its source goes to the trash.

import { savedMoves } from "../core/device";
import type { Folder } from "../core/types";
import { plain, plural } from "./format";
import { OWN, type Audience, type Gain, type Port } from "./port";
import { fail, say, vault } from "./store";
import { moving, port, rows, setMoves } from "./shares";

/** What a move writes down before its first step, sealed for the device. */
interface Note {
  title: string;
  target: string;
  /** The items, and the names that they get at the destination. */
  items: { id: string; name: string }[];
}
interface TreeEntry { path: string; folder?: boolean; id?: string; version?: string; size?: number; mtimeMs?: number; error?: string; segments?: number[] }

const here = (id: string) => (id === OWN ? (vault()?.vaultId ?? "") : id);
const side = (vaultId: string) => (vaultId === vault()?.vaultId ? OWN : vaultId);
const tree = async (p: Port, id: string): Promise<TreeEntry[]> => (await p.core().call("treePlan", { ids: [id] })).entries;

/** Who else can open what is in a vault, as its signed history says. The
 *  invited ones have no key yet and are named as well. */
async function readers(id: string, p: Port): Promise<Gain[]> {
  if (id === OWN) return [];
  const me = p.vault()!.person;
  const { people } = (await p.core().call("people")) as { people: { member: string; name: string | null; role: string; state: string; me: boolean; devices: unknown[] }[] };
  const list = people
    .filter((x) => x.member !== me?.member && !x.me && (x.devices.length || ["active", "invited"].includes(x.state)))
    .map((x) => ({ name: `${x.name ?? "Somebody"}${x.devices.length ? "" : " (invited)"}`, role: x.role }));
  if (me) list.push({ name: "the owner of the folder", role: "owner" });
  return list.sort((a, b) => a.name.localeCompare(b.name));
}

/** What a move would do, and who gains access. */
export async function audience(from: string, to: string, ids: string[]): Promise<Audience> {
  const [s, t] = [await port(from), await port(to)];
  if (!t.vault()!.contribute) throw new Error("you may only look at the folder that would receive the files");
  if (!s.vault()!.contribute) throw new Error("you may only look at this folder; download the files instead");
  await Promise.all([s.core().call("refresh"), t.core().call("refresh")]);
  const all = (await Promise.all(ids.map((id) => tree(s, id)))).flat();
  const bad = all.find((e) => e.error);
  if (bad) throw new Error(`${bad.path} cannot be read: ${bad.error}`);
  const files = all.filter((e) => !e.folder);
  const gains = await readers(to, t);
  return {
    files: files.length, folders: all.length - files.length, bytes: files.reduce((n, e) => n + (e.size ?? 0), 0),
    gains, target: t.title(), confirm: JSON.stringify([here(to), gains]),
  };
}

/** A name that is free at the destination: a taken one gets a number. */
async function freeNames(t: Port, names: string[]): Promise<string[]> {
  const out: string[] = [];
  for (const name of names) {
    const at = name.lastIndexOf(".");
    const [stem, end] = at > 0 ? [name.slice(0, at), name.slice(at)] : [name, ""];
    for (let n = 1; ; n++) {
      const next = n === 1 ? name : `${stem} (${n})${end}`;
      const { names: r } = await t.core().call("preflight", { id: t.vault()!.root, names: [...out, next] });
      if (r.at(-1).state === "invalid") throw new Error(`${name}: ${r.at(-1).reason}`);
      if (r.at(-1).state === "ok" && !r.at(-1).alike) {
        out.push(next);
        break;
      }
    }
  }
  return out;
}

/** Starts a move that the person confirmed. It ends when it is under way. */
export async function start(from: string, to: string, ids: string[], confirm: string) {
  const [s, t] = [await port(from), await port(to)];
  const now = await audience(from, to, ids);
  if (now.confirm !== confirm) throw new Error("Who can open the folder changed. Look at the list again.");
  if (!(await t.mayAdd())) return;
  const tops = await Promise.all(ids.map(async (id) => ({ id, name: (await tree(s, id))[0]?.path ?? "" })));
  const names = await freeNames(t, tops.map((x) => x.name));
  const items = tops.map((x, i) => ({ id: x.id, name: names[i] }));
  const note: Note = { title: tops.length === 1 ? tops[0].name : `${tops[0].name} and ${tops.length - 1} more`, target: t.title(), items };
  const id = crypto.randomUUID();
  const { sealed } = await s.core().call("sealNotes", { notes: [note] });
  // The record comes before the first step.
  await savedMoves.add({ id, from: here(from), to: here(to), note: sealed[0] });
  setMoves((l) => [...l, { id, from, to, title: note.title, target: note.target, done: 0, files: now.files, state: "moving", reason: "" }]);
  void run(id, note, from, to);
}

/** Goes on with the moves that an earlier page did not complete. */
export async function goOn() {
  for (const m of await savedMoves.list()) {
    if (moving().some((x) => x.id === m.id)) continue;
    const [from, to] = [side(m.from), side(m.to)];
    const has = (id: string) => (id === OWN ? !!vault() : rows().some((r) => r.vaultId === id));
    if (!has(from) || !has(to)) {
      // Without one of the two vaults it can never end.
      if (vault()) {
        await savedMoves.remove(m.id);
        fail("A move between two folders cannot go on, because this browser lost the keys of one of them. What was not moved is where it was; a part may be in both places.");
      }
      continue;
    }
    setMoves((l) => [...l, { id: m.id, from, to, title: "Files", target: rows().find((r) => r.vaultId === to)?.name ?? "your own files", done: 0, files: 0, state: "moving", reason: "" }]);
    void again(m.id);
  }
}

export async function again(id: string) {
  const m = (await savedMoves.list()).find((x) => x.id === id);
  if (!m) return void setMoves((l) => l.filter((x) => x.id !== id));
  patch(id, { state: "moving", reason: "" });
  try {
    const s = await port(side(m.from));
    const note = (await s.core().call("openNotes", { sealed: [m.note] })).notes[0] as Note | null;
    if (!note) throw new Error("this browser cannot read what it wrote down about the move");
    patch(id, { title: note.title, target: note.target });
    await run(id, note, side(m.from), side(m.to));
  } catch (e) {
    patch(id, { state: "stopped", reason: plain(e) });
  }
}

/** Ends a move where it is. Nothing is deleted on either side. */
export async function giveUp(id: string) {
  await savedMoves.remove(id);
  setMoves((l) => l.filter((x) => x.id !== id));
}

const patch = (id: string, p: Partial<ReturnType<typeof moving>[number]>) => setMoves((l) => l.map((m) => (m.id === id ? { ...m, ...p } : m)));

async function run(id: string, note: Note, from: string, to: string) {
  /** Locked, or given up by the person. */
  const over = () => !moving().some((m) => m.id === id);
  try {
    const [s, t] = [await port(from), await port(to)];
    let files = 0;
    let done = 0;
    const kept: string[] = [];
    for (const item of note.items) {
      // Read against what the services have now, not what this page saw.
      await Promise.all([s.core().call("refresh"), t.core().call("refresh")]);
      const before = await tree(s, item.id).catch(() => null);
      // Its source is in the trash already: this one was complete.
      if (!before?.length) continue;
      const list = before.filter((e) => !e.folder);
      patch(id, { files: (files += list.length) });
      const top = before[0].path;
      const paths = before.filter((e) => e.folder).map((e) => [item.name, ...e.path.split("/").slice(1)]);
      const folders = new Map<string, string>([["", t.vault()!.root]]);
      if (paths.length) {
        const r = await t.made(() => t.core().call("newFolders", { id: t.vault()!.root, paths }), true);
        paths.forEach((p, i) => {
          if (!r.folders[i].id) throw new Error(`${p.join("/")}: ${r.folders[i].reason}`);
          folders.set(p.join("/"), r.folders[i].id);
        });
      }
      let same = true;
      for (const e of list) {
        if (over()) return;
        const path = [item.name, ...e.path.split("/").slice(1)];
        same = (await copy(s, t, e, folders.get(path.slice(0, -1).join("/"))!, path.at(-1)!)) && same;
        patch(id, { done: ++done });
      }
      if (over()) return;
      // Only what is unchanged since goes: the copies are of these versions.
      await s.core().call("refresh");
      const after = await tree(s, item.id);
      const shape = (l: TreeEntry[]) => JSON.stringify(l.map((e) => [e.path, e.version ?? ""]).sort());
      if (!same || shape(after) !== shape(before)) {
        kept.push(top);
        continue;
      }
      await s.change("trashItem", { ids: [item.id] });
      await t.change("refresh", {});
    }
    await giveUp(id);
    if (kept.length) fail(`${kept.join(", ")} changed while it was copied to ${note.target}, so it is in both places now. Look at both, and delete the one that you do not need.`);
    else say(`${note.title} is in ${note.target} now. The source is in the trash, with its earlier versions.`);
  } catch (e) {
    if (!over()) patch(id, { state: "stopped", reason: plain(e) });
  }
}

/** Copies one file and reads it back at the destination. False when another
 *  file has its name there. A copy of an earlier attempt counts. */
async function copy(s: Port, t: Port, e: TreeEntry, folder: string, name: string): Promise<boolean> {
  const plan = await s.core().call("readPlan", { id: e.id, version: e.version });
  const there = async () => ((await t.core().call("folder", { id: folder })) as Folder).entries.find((x) => x.name === name);
  let copy = await there();
  if (!copy) {
    const { verify } = await s.core().call("verifyStart");
    const parts: Blob[] = [];
    // A blob for each part, which the browser may keep outside its memory.
    for (let i = 0; i < plan.segments.length; i++) parts.push(new Blob([(await s.core().segment(e.id!, plan.version, i, undefined, undefined, verify)) as BlobPart]));
    if (!(await s.core().checked(e.id!, plan.version, verify)).matches) throw new Error(`${name} does not match its whole-file digest`);
    await t.put(new File(parts, name, { lastModified: e.mtimeMs ?? Date.now() }), folder);
    copy = await there();
    if (!copy) throw new Error(`${name} did not arrive`);
  }
  if (copy.kind !== "file") return false;
  const got = await t.core().call("readPlan", { id: copy.id });
  if (got.fileDigest !== plan.fileDigest || got.size !== plan.size) return false;
  const back = await t.core().verify(copy.id, got.version);
  if (!back.matches) throw new Error(`${name} was not stored whole; the source stays where it is`);
  return true;
}

/** The moves of one page, in words. */
export const words = (m: { done: number; files: number; title: string; target: string }) =>
  `Moving ${m.title} to ${m.target}${m.files ? `: ${m.done} of ${plural(m.files, "file")}` : ""}. Until it is complete, files can be in both places.`;
