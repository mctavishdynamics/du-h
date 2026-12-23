// What happens between choosing files and the queue: reading a drop, making
// folders, checking names, and the questions about names that are taken. It
// belongs to the vault and not to a surface, so it goes on when the owner
// looks at something else.

import { createSignal, For, Show } from "solid-js";
import type { Collision, Facts } from "../core/types";
import { Dialog } from "./parts";
import {
  attempt, changed, core, enqueue, leaving, onLock, say, setGathering, setLeaving, type Gathering, type Incoming,
} from "./store";
import { plain, plural, size, time } from "./format";

/** The files and folders of a drop, or of a file dialog. */
export interface Chosen {
  files: Incoming[];
  /** Folders of the drop, so that empty ones are kept. */
  dirs: string[][];
  /** What the browser could not read. */
  bad: string[];
}

type Answer = "skip" | Collision;

interface Clash {
  name: string;
  state: "identical" | "similar";
  existing: { id: string; name: string; kind: string };
  incoming: File;
  known?: Facts;
}

interface Refusal {
  invalid: { name: string; reason: string }[];
  unreadable: string[];
  duplicates: string[];
}

const [question, setQuestion] = createSignal<{ clash: Clash; left: number; done: (c: Answer, all: boolean) => void } | null>(null);
const [refusal, setRefusal] = createSignal<Refusal | null>(null);

/** Counts the locks: what began before one ends without a trace. */
let era = 0;
class Over extends Error {}
onLock(() => {
  era++;
  setQuestion(null);
  setRefusal(null);
  setGathering([]);
});

/** One question at a time, whichever drop it belongs to. */
let asking: Promise<unknown> = Promise.resolve();
function ask(clash: Clash, left: number): Promise<{ c: Answer; all: boolean }> {
  const mine = asking.then(
    () =>
      new Promise<{ c: Answer; all: boolean }>((answer) =>
        setQuestion({
          clash,
          left,
          done: (c, all) => {
            setQuestion(null);
            answer({ c, all });
          },
        }),
      ),
  );
  asking = mine;
  return mine;
}

async function readEntry(e: FileSystemEntry, path: string[], to: Chosen, go: () => void) {
  go();
  if (e.isFile) {
    await new Promise<void>((done) =>
      (e as FileSystemFileEntry).file(
        (file) => (to.files.push({ file, path }), done()),
        () => (to.bad.push([...path, e.name].join("/")), done()),
      ),
    );
    return;
  }
  const own = [...path, e.name];
  to.dirs.push(own);
  const reader = (e as FileSystemDirectoryEntry).createReader();
  for (;;) {
    const some = await new Promise<FileSystemEntry[]>((done) => reader.readEntries(done, () => (to.bad.push(own.join("/")), done([]))));
    if (!some.length) return;
    for (const x of some) await readEntry(x, own, to, go);
  }
}

/** Uploads what was dropped into the folder `into`. */
export function dropped(items: DataTransferItem[], into: string) {
  // The entries are gone after the first pause, so they are taken now.
  const entries: (FileSystemEntry | File)[] = [];
  for (const i of items) {
    const x = i.kind === "file" && (i.webkitGetAsEntry() ?? i.getAsFile());
    if (x) entries.push(x);
  }
  return entries.length
    ? gather(into, async (go) => {
        const to: Chosen = { files: [], dirs: [], bad: [] };
        for (const x of entries) {
          if (x instanceof File) to.files.push({ file: x, path: [] });
          else await readEntry(x, [], to, go);
        }
        return to;
      })
    : Promise.resolve();
}

/** Uploads what a file dialog gave into the folder `into`. */
export function picked(list: FileList | null, into: string) {
  const files = [...(list ?? [])].map((file) => ({ file, path: file.webkitRelativePath.split("/").slice(0, -1).filter(Boolean) }));
  return files.length ? gather(into, async () => ({ files, dirs: [], bad: [] })) : Promise.resolve();
}

/** The same file as in the vault, as far as size and time tell. */
const same = (f: File, known?: Facts) =>
  known?.size === f.size && known.mtimeMs !== undefined && Math.abs(known.mtimeMs - f.lastModified) < 1000;

async function gather(into: string, read: (go: () => void) => Promise<Chosen>) {
  const mine = era;
  let stopped = false;
  /** Ends here when the owner stopped it or the vault is locked. */
  const go = () => {
    if (stopped || mine !== era) throw new Over();
  };
  let shown: Gathering = { files: 0, folders: 0, made: 0, stop: () => (stopped = true) };
  const show = (p: Partial<Gathering>) => {
    const next = { ...shown, ...p };
    const before = shown;
    shown = next;
    setGathering((l) => (l.includes(before) ? l.map((g) => (g === before ? next : g)) : [...l, next]));
  };
  const refused: Refusal = { invalid: [], unreadable: [], duplicates: [] };
  const batch = crypto.randomUUID();
  let queued = 0;
  let equal = 0;
  const skipped: string[] = [];
  let folders = false;
  show({});
  try {
    const { files, dirs, bad } = await read(go);
    go();
    refused.unreadable = bad;
    // Folders first, so that empty ones are kept and names are checked
    // before anything is sent.
    const made = new Map<string, string | null>([["", into]]);
    const all = new Map<string, string[]>();
    for (const d of [...dirs, ...files.map((f) => f.path)])
      for (let i = 1; i <= d.length; i++) all.set(d.slice(0, i).join("/"), d.slice(0, i));
    show({ files: files.length, folders: all.size });
    for (const d of [...all.values()].sort((a, b) => a.length - b.length)) {
      const parent = made.get(d.slice(0, -1).join("/"));
      const path = d.join("/");
      if (!parent) {
        made.set(path, null);
        continue;
      }
      const name = d.at(-1)!;
      const n = (await core.call("preflight", { id: parent, names: [name] })).names[0];
      go();
      if (n.state === "ok") {
        folders = true;
        made.set(path, (await core.call("newFolder", { id: parent, name })).id);
        go();
      } else if (n.state === "identical" && n.existing.kind === "folder") made.set(path, n.existing.id);
      else {
        refused.invalid.push({ name: path, reason: n.state === "invalid" ? n.reason : `${n.existing.name} is in the way` });
        made.set(path, null);
      }
      show({ made: shown.made + 1 });
    }
    const groups = new Map<string, Incoming[]>();
    for (const f of files) {
      const path = f.path.join("/");
      const group = groups.get(path);
      if (group) group.push(f);
      else groups.set(path, [f]);
    }
    const clashes: { f: Incoming; target: string; clash: Clash }[] = [];
    for (const [path, group] of groups) {
      const target = made.get(path);
      if (!target) {
        refused.invalid.push(...group.map((f) => ({ name: [...f.path, f.file.name].join("/"), reason: "Its folder could not be made" })));
        continue;
      }
      const { names } = await core.call("preflight", { id: target, names: group.map((g) => g.file.name) });
      go();
      const ready: Incoming[] = [];
      names.forEach((n: any, i: number) => {
        const f = group[i];
        const full = [...f.path, n.name].join("/");
        if (n.state === "ok") ready.push(f);
        else if (n.state === "invalid") refused.invalid.push({ name: full, reason: n.reason });
        else if (n.state === "duplicate") refused.duplicates.push(full);
        else clashes.push({ f, target, clash: { ...n, incoming: f.file } });
      });
      // A file whose name is free waits for no question about another.
      enqueue(ready.map((f) => ({ ...f, target, collision: "ask" })), batch);
      queued += ready.length;
    }
    // What the vault has already, by size and time, is no question.
    const taken = clashes.filter((x) => x.clash.state === "identical" && x.clash.existing.kind === "file");
    for (let i = 0; i < taken.length; i += 60) {
      const some = taken.slice(i, i + 60);
      const facts: Record<string, Facts> = await core.call("facts", { ids: some.map((x) => x.clash.existing.id) }).catch(() => ({}));
      go();
      for (const x of some) x.clash.known = facts[x.clash.existing.id];
    }
    const open = clashes.filter((x) => !same(x.f.file, x.clash.known));
    equal = clashes.length - open.length;
    // While questions wait, the owner decides and nothing is prepared.
    if (open.length) setGathering((l) => l.filter((g) => g !== shown));
    let always: Answer | null = null;
    for (const [i, x] of open.entries()) {
      let c: Answer | null = always;
      if (c === "newVersion" && x.clash.existing.kind === "folder") c = null;
      if (!c) {
        const a = await ask(x.clash, open.length - i - 1);
        go();
        c = a.c;
        if (a.all) always = c;
      }
      if (c === "skip") skipped.push(x.f.file.name);
      else {
        enqueue([{ ...x.f, target: x.target, collision: c }], batch);
        queued++;
      }
    }
  } catch (e) {
    if (mine !== era) return;
    if (!(e instanceof Over)) say(plain(e));
    else say(queued ? `Stopped. ${plural(queued, "file")} already in the queue ${queued === 1 ? "goes" : "go"} on.` : "Stopped. No file was uploaded.");
  } finally {
    setGathering((l) => l.filter((g) => g !== shown));
  }
  if (mine !== era) return;
  if (refused.invalid.length || refused.unreadable.length || refused.duplicates.length)
    // Another drop may have left a list that the owner has not read.
    setRefusal((r) => ({
      invalid: [...(r?.invalid ?? []), ...refused.invalid],
      unreadable: [...(r?.unreadable ?? []), ...refused.unreadable],
      duplicates: [...(r?.duplicates ?? []), ...refused.duplicates],
    }));
  const left = [
    skipped.length === 1 ? `${skipped[0]} was skipped.` : skipped.length ? `${skipped.length} files were skipped.` : "",
    equal ? `${plural(equal, "file")} ${equal === 1 ? "is" : "are"} in the vault already.` : "",
  ].filter(Boolean);
  if (left.length && !stopped) say([queued ? `Uploading ${plural(queued, "file")}.` : "", ...left].filter(Boolean).join(" "));
  if (folders) await attempt(changed);
}

// -- what it asks and says, over every surface -----------------------------------------

/** One collision at a time; nothing is chosen by default. */
function CollisionDialog(p: { clash: Clash; left: number; onChoice: (c: Answer, all: boolean) => void }) {
  const [all, setAll] = createSignal(false);
  const folderThere = () => p.clash.existing.kind === "folder";
  return (
    // Escape leaves out this file and no other.
    <Dialog title={p.clash.state === "identical" ? "This name is taken" : "These names look alike"} onClose={() => p.onChoice("skip", false)} alert>
      <dl class="facts">
        <dt>In the vault</dt>
        <dd>
          {p.clash.existing.name}
          <Show when={p.clash.known?.size !== undefined}>
            <span class="dim">, {size(p.clash.known!.size)}, {time(p.clash.known!.mtimeMs)}</span>
          </Show>
          <Show when={folderThere()}><span class="dim">, a folder</span></Show>
        </dd>
        <dt>Incoming</dt>
        <dd>
          {p.clash.name}<span class="dim">, {size(p.clash.incoming.size)}, {time(p.clash.incoming.lastModified)}</span>
        </dd>
      </dl>
      <Show when={p.clash.state !== "identical"}>
        <p class="dim">The names differ only in case or in how accents are written. Some systems cannot keep both in one folder.</p>
      </Show>
      <Show when={p.left > 0}>
        <label class="check">
          <input type="checkbox" checked={all()} onChange={(e) => setAll(e.currentTarget.checked)} />
          <span>Do the same for {plural(p.left, "more collision")}</span>
        </label>
      </Show>
      <footer>
        <button class="btn" onClick={() => p.onChoice("skip", all())}>Skip</button>
        <button class="btn" onClick={() => p.onChoice("keepBoth", all())}>Keep both</button>
        <Show when={!folderThere()}>
          <button class="btn" onClick={() => p.onChoice("newVersion", all())}>Add as new version</button>
        </Show>
      </footer>
    </Dialog>
  );
}

/** The dialogs that belong to work under way, whatever surface shows. */
export function Asks() {
  const go = () => {
    const l = leaving()!;
    setLeaving(null);
    l.go();
  };
  return (
    <>
      <Show when={question()} keyed>{(q) => <CollisionDialog clash={q.clash} left={q.left} onChoice={q.done} />}</Show>
      <Show when={refusal()}>
        <Dialog title="Some items were not uploaded" onClose={() => setRefusal(null)} footer={<button class="btn primary" onClick={() => setRefusal(null)}>Close</button>}>
          <ul class="table">
            <For each={refusal()!.invalid}>{(x) => <li class="line"><span class="grow cut">{x.name}</span><span class="dim">{x.reason}</span></li>}</For>
            <For each={refusal()!.duplicates}>{(x) => <li class="line"><span class="grow cut">{x}</span><span class="dim">Another chosen file has this name</span></li>}</For>
            <For each={refusal()!.unreadable}>{(x) => <li class="line"><span class="grow cut">{x}</span><span class="dim">The browser could not read it</span></li>}</For>
          </ul>
        </Dialog>
      </Show>
      <Show when={leaving()}>
        <Dialog title={leaving()!.count === 1 ? "One transfer is not finished" : `${leaving()!.count} transfers are not finished`} alert onClose={() => setLeaving(null)} footer={
          <>
            <button class="btn" onClick={go}>{leaving()!.how} now</button>
            <button class="btn primary" onClick={() => setLeaving(null)}>Keep working</button>
          </>
        }>
          <p>{leaving()!.how === "Lock" ? "Locking" : "Signing out"} stops {leaving()!.count === 1 ? "it" : "them"}. To continue an upload later, unlock the vault and choose the same file again.</p>
        </Dialog>
      </Show>
    </>
  );
}
