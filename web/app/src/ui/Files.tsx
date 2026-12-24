// The file browser: list or grid of one folder, selection, keyboard,
// upload with preflight, and the preview panel.

import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import type { Collision, Entry, Seen } from "../core/types";
import { coarse, covering, evidence, Icon, IconButton, Menu, State, roomy, Strip, worst, Dialog, type Choice } from "./parts";
import { Panel, Versions } from "./Panel";
import {
  attempt, change, core, download, edit, edited, enqueue, epoch, facts, folder, folderError, folderId, jobs, key, loadFolder,
  loadingFolder, offline, onLock, openFolder, say, setPreviewed, title, vault, wantFacts, type Incoming,
} from "./store";
import { plain, plural, size, time } from "./format";

// -- thumbnails ------------------------------------------------------------------------

const pictures = new Map<string, string>();
onLock(() => {
  for (const u of pictures.values()) URL.revokeObjectURL(u);
  pictures.clear();
});

/** A preview picture, asked for while its item is in view only. */
export function Picture(p: { entry: Entry; role: string; class?: string; onState?: (s: string) => void }) {
  const id = createMemo(() => `${p.entry.version}/${p.role}`);
  const [url, setUrl] = createSignal(pictures.get(id()) ?? "");
  createEffect(
    // A preview may be made after its file shows: a change asks again.
    on([id, epoch], ([k]) => {
      const have = pictures.get(k);
      setUrl(have ?? "");
      if (have) return p.onState?.("ready");
      if (!p.entry.media || !p.entry.version) return p.onState?.("none");
      const c = new AbortController();
      const timer = setTimeout(async () => {
        try {
          const r = await core.sidecar(p.entry.id, p.entry.version!, p.role, c.signal);
          p.onState?.(r.ok.state);
          if (r.ok.state !== "ready" || !/^image\/(jpeg|png|webp)$/.test(r.ok.contentType)) return;
          const u = URL.createObjectURL(new Blob([r.data as BlobPart], { type: r.ok.contentType }));
          pictures.set(k, u);
          if (pictures.size > 600) {
            const [old, address] = pictures.entries().next().value!;
            pictures.delete(old);
            URL.revokeObjectURL(address);
          }
          setPreviewed(p.entry.version!, true);
          setUrl(u);
        } catch {
          if (!c.signal.aborted) p.onState?.("failed");
        }
      }, 60);
      onCleanup(() => {
        clearTimeout(timer);
        c.abort();
      });
    }),
  );
  return (
    <Show when={url()} fallback={<Icon name={p.entry.kind === "folder" ? "folder" : "file"} />}>
      <img class={p.class} src={url()} alt="" draggable={false} />
    </Show>
  );
}

// -- dialogs -----------------------------------------------------------------------------

function NameDialog(p: { title: string; value: string; button: string; onSave: (name: string) => Promise<unknown>; onClose: () => void }) {
  const [name, setName] = createSignal(p.value);
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  let input!: HTMLInputElement;
  onMount(() =>
    requestAnimationFrame(() => {
      input.focus();
      const dot = p.value.lastIndexOf(".");
      input.setSelectionRange(0, dot > 0 ? dot : p.value.length);
    }),
  );
  const submit = async (e: Event) => {
    e.preventDefault();
    setBusy(true);
    try {
      await p.onSave(name());
      p.onClose();
    } catch (x) {
      setError(plain(x));
    }
    setBusy(false);
  };
  return (
    <Dialog title={p.title} onClose={p.onClose}>
      <form class="section" onSubmit={submit}>
        <label class="field">
          <span class="sr">Name</span>
          <input ref={input} class="input" value={name()} onInput={(e) => setName(e.currentTarget.value)} aria-invalid={!!error()} />
        </label>
        <Show when={error()}>
          <p class="error" role="alert">{error()}</p>
        </Show>
        <footer>
          <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
          <button class="btn primary" disabled={busy() || !name()}>{p.button}</button>
        </footer>
      </form>
    </Dialog>
  );
}

export function FolderPicker(p: { title: string; button: string; exclude: string[]; onPick: (id: string) => void; onClose: () => void }) {
  const [list, setList] = createSignal<{ id: string; name: string; parent: string | null; depth: number }[]>([]);
  const [chosen, setChosen] = createSignal("");
  onMount(async () => {
    const { folders } = await core.call("folders");
    const out: any[] = [];
    const add = (parent: string | null, depth: number) => {
      for (const f of folders.filter((x: any) => x.parent === parent)) {
        if (p.exclude.includes(f.id)) continue;
        out.push({ ...f, name: f.parent ? f.name : title(), depth });
        add(f.id, depth + 1);
      }
    };
    add(null, 0);
    setList(out);
  });
  return (
    <Dialog
      title={p.title}
      onClose={p.onClose}
      footer={
        <>
          <button class="btn" onClick={p.onClose}>Cancel</button>
          <button class="btn primary" disabled={!chosen()} onClick={() => p.onPick(chosen())}>{p.button}</button>
        </>
      }
    >
      <div class="tree" role="radiogroup" aria-label="Folder">
        <For each={list()}>
          {(f) => (
            <button class="nav" role="radio" aria-checked={chosen() === f.id} aria-current={chosen() === f.id ? "page" : undefined} style={{ "--depth": String(f.depth) }} onClick={() => setChosen(f.id)}>
              <Icon name="folder" />
              <span class="cut">{f.name}</span>
            </button>
          )}
        </For>
      </div>
    </Dialog>
  );
}

interface Clash {
  name: string;
  state: "identical" | "similar";
  existing: { id: string; name: string; kind: string; version: string | null };
  incoming?: File;
}

/** One collision at a time; nothing is chosen by default. */
function CollisionDialog(p: { clash: Clash; left: number; onChoice: (c: "skip" | Collision, all: boolean) => void; onCancel: () => void }) {
  const [all, setAll] = createSignal(false);
  const folderThere = () => p.clash.existing.kind === "folder";
  const known = () => {
    const e = folder()?.entries.find((x) => x.id === p.clash.existing.id);
    return e && facts[key(e)];
  };
  return (
    <Dialog title={p.clash.state === "identical" ? "This name is taken" : "These names look alike"} onClose={p.onCancel} alert>
      <dl class="facts">
        <dt>In the vault</dt>
        <dd>
          {p.clash.existing.name}
          <Show when={known()?.size !== undefined}>
            <span class="dim">, {size(known()!.size)}, {time(known()!.mtimeMs)}</span>
          </Show>
        </dd>
        <dt>Incoming</dt>
        <dd>
          {p.clash.name}
          <Show when={p.clash.incoming}>
            <span class="dim">, {size(p.clash.incoming!.size)}, {time(p.clash.incoming!.lastModified)}</span>
          </Show>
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

// -- upload ----------------------------------------------------------------------------------

async function readEntry(e: FileSystemEntry, path: string[], files: Incoming[], dirs: string[][], bad: string[]) {
  if (e.isFile) {
    await new Promise<void>((done) =>
      (e as FileSystemFileEntry).file(
        (file) => (files.push({ file, path }), done()),
        () => (bad.push([...path, e.name].join("/")), done()),
      ),
    );
    return;
  }
  const own = [...path, e.name];
  dirs.push(own);
  const reader = (e as FileSystemDirectoryEntry).createReader();
  for (;;) {
    const some = await new Promise<FileSystemEntry[]>((done) => reader.readEntries(done, () => (bad.push(own.join("/")), done([]))));
    if (!some.length) return;
    for (const x of some) await readEntry(x, own, files, dirs, bad);
  }
}

interface Refusal {
  invalid: { name: string; reason: string }[];
  unreadable: string[];
  duplicates: string[];
}

export function Files(p: { onMenu: () => void }) {
  const [selected, setSelected] = createSignal<Set<string>>(new Set<string>());
  const [focus, setFocus] = createSignal(0);
  const [anchor, setAnchor] = createSignal(0);
  const [grid, setGrid] = createSignal(localStorage.getItem("view") === "grid");
  const [panel, setPanel] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [found, setFound] = createSignal<{ entries: Entry[]; coverage: { indexed: number; total: number } } | null>(null);
  const [searching, setSearching] = createSignal(false);
  const [filter, setFilter] = createSignal("");
  const [showFilter, setShowFilter] = createSignal(false);
  const [sort, setSort] = createSignal<{ by: "name" | "size" | "time"; down: boolean }>({ by: "name", down: false });
  const [naming, setNaming] = createSignal<"folder" | Entry | null>(null);
  const [moving, setMoving] = createSignal<string[] | null>(null);
  const [versions, setVersions] = createSignal<Entry | null>(null);
  const [clash, setClash] = createSignal<{ clash: Clash; left: number; done: (c: "skip" | Collision | "cancel", all: boolean) => void } | null>(null);
  const [refusal, setRefusal] = createSignal<Refusal | null>(null);
  const [context, setContext] = createSignal<{ x: number; y: number } | null>(null);
  const [dropping, setDropping] = createSignal(false);
  const [top, setTop] = createSignal(0);
  const [box, setBox] = createSignal({ w: 800, h: 600 });
  let content!: HTMLDivElement;
  let search!: HTMLInputElement;
  let pick!: HTMLInputElement;
  let pickFolder!: HTMLInputElement;

  const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
  const entries = createMemo(() => {
    const hits = found()?.entries;
    const base = hits ? edited(hits) : (folder()?.entries ?? []);
    const f = filter().trim().toLocaleLowerCase();
    const list = base.filter((e) => !f || e.name.toLocaleLowerCase().includes(f));
    if (found()) return list;
    const { by, down } = sort();
    const value = (e: Entry) => (by === "size" ? facts[key(e)]?.size : facts[key(e)]?.mtimeMs) ?? -1;
    return [...list].sort((a, b) => {
      if (a.kind !== b.kind) return a.kind === "folder" ? -1 : 1;
      const o = by === "name" ? collator.compare(a.name, b.name) : value(a) - value(b);
      return down ? -o : o;
    });
  });
  /** An empty folder has its own upload button, the only primary one. */
  const bare = () => writable() && !!folder() && !entries().length && !found() && !filter();
  const picked = () => entries().filter((e) => selected().has(e.id));
  const one = () => (picked().length === 1 ? picked()[0] : null);

  createEffect(on(folderId, () => {
    setSelected(new Set<string>());
    setFocus(0);
    setAnchor(0);
    setQuery("");
    setFound(null);
    content?.scrollTo(0, 0);
  }));
  // Sorting by facts needs those of every file.
  createEffect(() => sort().by !== "name" && wantFacts(folder()?.entries ?? []));

  // -- search: results update as the owner types -----------------------------
  let searchCount = 0;
  createEffect(on([query, folder], ([q]) => {
    const mine = ++searchCount;
    if (!q.trim()) {
      setFound(null);
      setSearching(false);
      return;
    }
    setSearching(true);
    const t = setTimeout(async () => {
      const r = await core.call("search", { query: q }).catch(() => null);
      if (mine !== searchCount) return;
      setFound(r);
      setSearching(false);
    }, 120);
    onCleanup(() => clearTimeout(t));
  }));

  // -- the window of rows ------------------------------------------------------
  const rowPx = () => (roomy() ? 44 : 0) || parseFloat(getComputedStyle(document.documentElement).fontSize) * 2 * (32 / 26);
  const [row, setRow] = createSignal(32);
  const TILE = { w: 176, h: 184 };
  const across = () => (grid() ? Math.max(1, Math.floor((box().w - 16) / TILE.w)) : 1);
  const lineH = () => (grid() ? TILE.h : row());
  const shown = createMemo(() => {
    const over = 6;
    const first = Math.max(0, Math.floor(top() / lineH()) - over) * across();
    const count = (Math.ceil(box().h / lineH()) + 2 * over) * across();
    return entries().slice(first, first + count).map((entry, i) => ({ entry, index: first + i }));
  });
  createEffect(() => wantFacts(shown().map((s) => s.entry)));
  // A row belongs to its item for as long as it shows: a new reading of the
  // folder changes what it says and never replaces it under the pointer.
  const live = createMemo(() => new Map(shown().map((s) => [s.entry.id, s])));
  const ids = createMemo(() => shown().map((s) => s.entry.id));
  const rowOf = (id: string) => {
    const now = createMemo((last: { entry: Entry; index: number }) => live().get(id) ?? last, live().get(id)!);
    return {
      get entry() {
        return now().entry;
      },
      get index() {
        return now().index;
      },
    };
  };
  onMount(() => {
    setRow(Math.round(rowPx()));
    const o = new ResizeObserver(() => {
      setBox({ w: content.clientWidth, h: content.clientHeight });
      setRow(Math.round(rowPx()));
    });
    o.observe(content);
    onCleanup(() => o.disconnect());
    const keys = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "f") {
        e.preventDefault();
        search.focus();
        search.select();
      }
    };
    addEventListener("keydown", keys);
    onCleanup(() => removeEventListener("keydown", keys));
  });
  const reveal = (i: number) => {
    const y = Math.floor(i / across()) * lineH();
    const pad = grid() ? 0 : row();
    if (y < content.scrollTop) content.scrollTop = y;
    else if (y + lineH() + pad > content.scrollTop + content.clientHeight) content.scrollTop = y + lineH() + pad - content.clientHeight;
  };

  // -- actions ---------------------------------------------------------------------
  const writable = () => !!vault()?.contribute && !offline();
  // Over the list, the preview is a place of its own: Back closes it.
  createEffect(on(panel, (open) => {
    if (open && covering()) history.pushState({ ...history.state, panel: true }, "");
    else if (!open && history.state?.panel) history.back();
  }, { defer: true }));
  const back = () => panel() && !history.state?.panel && setPanel(false);
  addEventListener("popstate", back);
  onCleanup(() => removeEventListener("popstate", back));
  const open = (e: Entry) => {
    if (e.kind === "folder") void openFolder(e.id);
    else {
      setSelected(new Set([e.id]));
      setPanel(true);
    }
  };
  /** What the device knows about a name before it is saved. */
  const free = async (parent: string, name: string, self?: string) => {
    const n = (await core.call("preflight", { id: parent, names: [name] })).names[0];
    if (n.state === "invalid") throw new Error(n.reason);
    if (n.existing && n.existing.id !== self) throw new Error(`${n.existing.name} is in this folder already. Choose another name.`);
  };
  const newFolder = async (name: string) => {
    const parent = folderId();
    await free(parent, name);
    // With its own identifier from the start, it can be opened at once: the
    // core answers in order.
    const newId = crypto.randomUUID().replaceAll("-", "");
    const row: Entry = {
      id: newId, name, kind: "folder", version: null, revision: 0, versions: 0, similar: false, media: null, saving: true,
    };
    void edit(
      (rows, at) => (at !== parent || rows.some((r) => r.name === name) ? rows : [...rows, row]),
      () => core.call("newFolder", { id: parent, name, newId }),
    );
  };
  const rename = async (e: Entry, name: string) => {
    if (name === e.name) return;
    await free(e.parent ?? folderId(), name, e.id);
    void edit(
      (rows) => rows.map((r) => (r.id === e.id ? { ...r, name, saving: true } : r)),
      () => core.call("renameItem", { id: e.id, name }),
    );
  };
  const without = (ids: string[], to?: string) => (rows: Entry[], at?: string) =>
    to && (!at || at === to) ? rows : rows.filter((r) => !ids.includes(r.id));
  const trash = (list: Entry[]) => {
    const ids = list.map((e) => e.id);
    const saved = edit(without(ids), () => core.call("trashItem", { ids }));
    setSelected(new Set<string>());
    say(list.length === 1 ? `${list[0].name} is in the trash.` : `${list.length} items are in the trash.`, () =>
      void saved.then((ok) => ok && attempt(() => change("untrashItem", { ids }))),
    );
  };
  const move = (ids: string[], to: string) => {
    if (to === folderId() && !found()) return;
    setSelected(new Set<string>());
    void edit(without(ids, to), () => core.call("moveItem", { ids, folder: to })).then((ok) => ok && say(`Moved ${plural(ids.length, "item")}.`));
  };

  async function upload(files: Incoming[], dirs: string[][], bad: string[], into = folderId()) {
    // Folders first, so that empty ones are kept and names are checked
    // before anything is sent.
    const invalid: Refusal["invalid"] = [];
    const duplicates: string[] = [];
    const made = new Map<string, string | null>([["", into]]);
    const all = new Map<string, string[]>();
    for (const d of [...dirs, ...files.map((f) => f.path)])
      for (let i = 1; i <= d.length; i++) all.set(d.slice(0, i).join("/"), d.slice(0, i));
    try {
      for (const d of [...all.values()].sort((a, b) => a.length - b.length)) {
        const parent = made.get(d.slice(0, -1).join("/"));
        const path = d.join("/");
        if (!parent) {
          made.set(path, null);
          continue;
        }
        const name = d.at(-1)!;
        const beside = [...all.values()].filter((x) => x.length === d.length && x.slice(0, -1).join("/") === d.slice(0, -1).join("/")).map((x) => x.at(-1)!);
        const { names } = await core.call("preflight", { id: parent, names: beside });
        const n = names[beside.indexOf(name)];
        // One made just before from the same source folder is no collision.
        const own = n.existing && beside.includes(n.existing.name) && n.existing.name !== name;
        if (n.state === "ok" || (n.state === "similar" && own)) made.set(path, (await core.call("newFolder", { id: parent, name, alike: n.alike })).id);
        else if (n.state === "invalid") {
          invalid.push({ name: path, reason: n.reason });
          made.set(path, null);
        } else if (n.existing.kind === "folder" && n.state === "identical") made.set(path, n.existing.id);
        else {
          invalid.push({ name: path, reason: `${n.existing.name} is in the way` });
          made.set(path, null);
        }
      }
      const batchId = crypto.randomUUID();
      const groups = new Map<string, Incoming[]>();
      for (const f of files) groups.set(f.path.join("/"), [...(groups.get(f.path.join("/")) ?? []), f]);
      const ready: { f: Incoming; target: string; seen: Seen }[] = [];
      const clashes: { f: Incoming; target: string; clash: Clash }[] = [];
      for (const [path, group] of groups) {
        const target = made.get(path);
        if (!target) continue;
        const { names } = await core.call("preflight", { id: target, names: group.map((g) => g.file.name) });
        names.forEach((n: any, i: number) => {
          const f = group[i];
          if (n.state === "ok") ready.push({ f, target, seen: { alike: n.alike } });
          else if (n.state === "invalid") invalid.push({ name: [...f.path, n.name].join("/"), reason: n.reason });
          else if (n.state === "duplicate") duplicates.push([...f.path, n.name].join("/"));
          else clashes.push({ f, target, clash: { ...n, incoming: f.file } });
        });
      }
      const chosen: { f: Incoming; target: string; c: Collision; seen: Seen }[] = [];
      let always: "skip" | Collision | null = null;
      for (let i = 0; i < clashes.length; i++) {
        const x = clashes[i];
        let c: "skip" | Collision | null = always;
        if (c === "newVersion" && x.clash.existing.kind === "folder") c = null;
        if (!c) {
          const a: { c: "skip" | Collision | "cancel"; all: boolean } = await new Promise((done) =>
            setClash({ clash: x.clash, left: clashes.length - i - 1, done: (c, all) => done({ c, all }) }),
          );
          setClash(null);
          if (a.c === "cancel") return;
          c = a.c;
          if (a.all) always = c;
        }
        if (c !== "skip") chosen.push({ f: x.f, target: x.target, c, seen: { expects: x.clash.existing.version ?? undefined } });
      }
      for (const r of ready) enqueue(r.f.file, r.target, "ask", batchId, r.seen);
      for (const r of chosen) enqueue(r.f.file, r.target, r.c, batchId, r.seen);
      if (all.size) await change("refresh", {});
    } catch (e) {
      say(plain(e));
    } finally {
      if (invalid.length || bad.length || duplicates.length) setRefusal({ invalid, unreadable: bad, duplicates });
    }
  }

  const fromInput = (list: FileList | null) => {
    const files = [...(list ?? [])].map((file) => ({ file, path: file.webkitRelativePath.split("/").slice(0, -1).filter(Boolean) }));
    if (files.length) void upload(files, [], []);
  };

  // -- selection and keyboard ----------------------------------------------------------
  const range = (a: number, b: number) => new Set(entries().slice(Math.min(a, b), Math.max(a, b) + 1).map((e) => e.id));
  const click = (e: MouseEvent, i: number) => {
    const id = entries()[i].id;
    if (e.shiftKey) setSelected(range(anchor(), i));
    else if (e.ctrlKey || e.metaKey) {
      setSelected((s) => {
        const n = new Set(s);
        if (!n.delete(id)) n.add(id);
        return n;
      });
      setAnchor(i);
    } else {
      setSelected(new Set([id]));
      setAnchor(i);
    }
    setFocus(i);
  };
  const keydown = (e: KeyboardEvent) => {
    if (e.target !== content) return;
    const n = entries().length;
    const steps: Record<string, number> = grid()
      ? { ArrowUp: -across(), ArrowDown: across(), ArrowLeft: -1, ArrowRight: 1 }
      : { ArrowUp: -1, ArrowDown: 1 };
    const page = Math.max(1, Math.floor(box().h / lineH()) - 1) * across();
    let to = -1;
    if (e.key in steps) to = focus() + steps[e.key];
    else if (e.key === "Home") to = 0;
    else if (e.key === "End") to = n - 1;
    else if (e.key === "PageDown") to = focus() + page;
    else if (e.key === "PageUp") to = focus() - page;
    if (to !== -1 || e.key in steps) {
      e.preventDefault();
      if (!n) return;
      to = Math.min(n - 1, Math.max(0, to));
      setFocus(to);
      if (e.shiftKey) setSelected(range(anchor(), to));
      else if (!(e.ctrlKey || e.metaKey)) {
        setSelected(new Set([entries()[to].id]));
        setAnchor(to);
      }
      reveal(to);
      return;
    }
    const at = entries()[focus()];
    const list = picked().length ? picked() : at ? [at] : [];
    if (e.key === "Enter" && at) open(at);
    else if (e.key === " " && at) {
      setSelected(new Set([at.id]));
      setPanel((x) => !x);
    } else if (e.key === "F2" && list.length === 1 && writable()) setNaming(list[0]);
    else if (e.key === "Delete" && list.length && writable()) trash(list);
    else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") setSelected(new Set(entries().map((x) => x.id)));
    else if (e.key === "Escape") {
      if (panel()) setPanel(false);
      else if (query()) setQuery("");
      else setSelected(new Set<string>());
    } else if (e.key === "Backspace") {
      const path = folder()?.path ?? [];
      if (path.length) void openFolder(path.at(-2)?.id ?? vault()!.root);
    } else return;
    e.preventDefault();
  };

  const act = (id: string) => {
    const list = picked();
    const e = list[0];
    if (!e) return;
    if (id === "open") open(e);
    else if (id === "download") for (const x of list.filter((x) => x.kind === "file")) void download(x);
    else if (id === "rename") setNaming(e);
    else if (id === "move") setMoving(list.map((x) => x.id));
    else if (id === "versions") setVersions(e);
    else if (id === "trash") trash(list);
    else if (id === "reveal") void openFolder(e.parent!);
  };
  const choices = (): Choice[] => {
    const list = picked();
    const out: Choice[] = [];
    if (list.length === 1) out.push({ id: "open", label: list[0].kind === "folder" ? "Open" : "Preview" });
    if (found() && list.length === 1) out.push({ id: "reveal", label: "Show in folder" });
    if (list.some((e) => e.kind === "file")) out.push({ id: "download", label: "Download", icon: "download" });
    if (list.length === 1 && list[0].kind === "file") out.push({ id: "versions", label: "Version history" });
    if (writable()) {
      if (list.length === 1) out.push({ id: "rename", label: "Rename", rule: true });
      out.push({ id: "move", label: "Move to a folder" }, { id: "trash", label: "Move to trash", icon: "trash", danger: true });
    }
    return out;
  };

  const drop = async (e: DragEvent, into?: string) => {
    e.preventDefault();
    e.stopPropagation();
    setDropping(false);
    const inner = e.dataTransfer?.getData("application/x-drive-items");
    if (inner) {
      if (into) move(JSON.parse(inner), into);
      return;
    }
    if (!writable()) return void say(offline() ? "The service is unreachable." : "This device may not add files.");
    // The entries are gone after the first pause, so they are taken now.
    const items = [...(e.dataTransfer?.items ?? [])].filter((i) => i.kind === "file").map((i) => i.webkitGetAsEntry());
    const files: Incoming[] = [];
    const dirs: string[][] = [];
    const bad: string[] = [];
    for (const x of items) if (x) await readEntry(x, [], files, dirs, bad);
    await upload(files, dirs, bad, into);
  };

  const label = (e: Entry) => {
    const f = facts[key(e)];
    if (e.kind === "folder") return `Folder ${e.name}${e.saving ? ", saving" : ""}`;
    return `${worst(evidence(e))}. ${e.name}, ${size(f?.size)}, ${time(f?.mtimeMs)}${e.similar ? ", similar names in this folder" : ""}`;
  };
  const moved = (e: Entry) => Object.values(jobs).find((j) => j.item === e.id && !["complete", "canceled"].includes(j.state));
  const common = (e: Entry, i: number) => ({
    id: `row-${i}`,
    role: "option" as const,
    "aria-selected": selected().has(e.id),
    "aria-label": label(e),
    "aria-posinset": i + 1,
    "aria-setsize": entries().length,
    draggable: writable(),
    onClick: (x: MouseEvent) => {
      click(x, i);
      if (coarse()) open(e);
    },
    onDblClick: () => open(e),
    onContextMenu: (x: MouseEvent) => {
      x.preventDefault();
      if (!selected().has(e.id)) {
        setSelected(new Set([e.id]));
        setAnchor(i);
      }
      setFocus(i);
      setContext(null);
      queueMicrotask(() => setContext({ x: x.clientX, y: x.clientY }));
    },
    onDragStart: (x: DragEvent) => {
      const ids = selected().has(e.id) ? [...selected()] : [e.id];
      x.dataTransfer!.setData("application/x-drive-items", JSON.stringify(ids));
      x.dataTransfer!.effectAllowed = "move";
    },
    onDragOver: (x: DragEvent) => {
      if (e.kind === "folder") {
        x.preventDefault();
        x.stopPropagation();
      }
    },
    onDrop: (x: DragEvent) => {
      if (e.kind === "folder") void drop(x, e.id);
    },
  });

  /** The actions of one row for a finger, which has no second button. */
  const More = (m: { entry: Entry; index: number }) => (
    <Show when={coarse()}>
      <button class="btn quiet icon more" tabindex="-1" aria-label={`Actions for ${m.entry.name}`} onDblClick={(x) => x.stopPropagation()}
        onClick={(x) => {
          x.stopPropagation();
          setSelected(new Set([m.entry.id]));
          setAnchor(m.index);
          setFocus(m.index);
          setContext(null);
          // After this tap has ended, or it would count as one outside.
          setTimeout(() => setContext({ x: x.clientX, y: x.clientY }));
        }}>
        <Icon name="more" />
      </button>
    </Show>
  );

  const Header = (h: { by: "name" | "size" | "time"; label: string; class?: string }) => (
    <button
      class={h.class}
      aria-label={`Sort by ${h.label}`}
      onClick={() => setSort((s) => ({ by: h.by, down: s.by === h.by ? !s.down : h.by !== "name" }))}
    >
      {h.label}
      {sort().by === h.by && !found() ? (sort().down ? " ↓" : " ↑") : ""}
    </button>
  );

  return (
    <>
      <h1 class="sr">{folder()?.path.at(-1)?.name ?? title()}</h1>
      <div class="bar tools">
        <IconButton class="menubtn" icon="menu" label="Vault menu" onClick={p.onMenu} />
        <nav class="crumbs" aria-label="Folder path">
          <button class="cut" aria-current={!folder()?.path.length ? "page" : undefined} onClick={() => void openFolder(vault()!.root)}>{title()}</button>
          <For each={folder()?.path}>
            {(c, i) => (
              <>
                <span aria-hidden="true">/</span>
                <button class="cut" aria-current={i() === folder()!.path.length - 1 ? "page" : undefined} onClick={() => void openFolder(c.id)}>{c.name}</button>
              </>
            )}
          </For>
        </nav>
        <Show when={picked().length}>
          <Menu label="Actions for the selection" items={choices()} onSelect={act} trigger={(t) => (
            <button {...t} class="btn">{picked().length === 1 ? "Actions" : `${picked().length} selected`}</button>
          )} />
        </Show>
        <Menu
          label="Upload"
          items={[{ id: "files", label: "Files", icon: "file" }, { id: "folder", label: "A folder", icon: "folder" }]}
          onSelect={(id) => (id === "files" ? pick : pickFolder).click()}
          trigger={(t) => (
            <button {...t} class="btn" classList={{ primary: !bare() }} aria-label="Upload" disabled={!writable()} title={writable() ? undefined : offline() ? "The service is unreachable" : "This device may not add files"}>
              <Icon name="upload" />
              <span class="label-wide">Upload</span>
            </button>
          )}
        />
        <button class="btn" aria-label="New folder" disabled={!writable()} onClick={() => setNaming("folder")}>
          <Icon name="plus" />
          <span class="label-wide">New folder</span>
        </button>
        <input ref={search} class="input search" type="search" placeholder="Search this vault" aria-label="Search names in this vault" value={query()} onInput={(e) => setQuery(e.currentTarget.value)}
          onKeyDown={(e) => {
            if (e.key === "Escape") (setQuery(""), content.focus());
            if (e.key === "ArrowDown" || e.key === "Enter") (e.preventDefault(), content.focus());
          }} />
        <IconButton icon={grid() ? "list" : "grid"} label={grid() ? "Show as list" : "Show as grid"} onClick={() => (setGrid(!grid()), localStorage.setItem("view", grid() ? "grid" : "list"))} />
        <IconButton icon="filter" label="Filter this folder" pressed={showFilter()} onClick={() => (setShowFilter(!showFilter()), setFilter(""))} />
        <input ref={pick} type="file" multiple hidden onChange={(e) => (fromInput(e.currentTarget.files), (e.currentTarget.value = ""))} />
        <input ref={pickFolder} type="file" hidden {...{ webkitdirectory: true }} onChange={(e) => (fromInput(e.currentTarget.files), (e.currentTarget.value = ""))} />
      </div>
      <Show when={showFilter()}>
        <div class="bar">
          <input class="input search" placeholder="Name contains" aria-label="Filter names in this folder" value={filter()} onInput={(e) => setFilter(e.currentTarget.value)} autofocus />
          <span class="dim">{plural(entries().length, "item")} shown</span>
        </div>
      </Show>
      <Show when={found()}>
        <div class="bar">
          <span class="grow dim" role="status">
            {plural(found()!.entries.length, "match", "matches")} on this device
            {found()!.coverage.indexed < found()!.coverage.total ? `; ${found()!.coverage.total - found()!.coverage.indexed} items are not indexed yet` : ""}
          </span>
          <button class="btn" onClick={() => setQuery("")}>Clear search</button>
        </div>
      </Show>
      <div class="body">
        <div
          ref={content}
          class="content"
          classList={{ drop: dropping() }}
          tabindex="0"
          role="listbox"
          aria-multiselectable="true"
          aria-label={found() ? "Search results" : "Files"}
          aria-busy={loadingFolder() || searching()}
          aria-activedescendant={entries().length ? `row-${focus()}` : undefined}
          onScroll={() => setTop(content.scrollTop)}
          onKeyDown={keydown}
          onClick={(e) => e.target === content && setSelected(new Set<string>())}
          onDragOver={(e) => {
            if (e.dataTransfer?.types.includes("Files")) {
              e.preventDefault();
              setDropping(true);
            }
          }}
          onDragLeave={(e) => !content.contains(e.relatedTarget as Node) && setDropping(false)}
          onDrop={(e) => void drop(e)}
        >
          <Show when={!folderError()} fallback={
            <State>
              <p class="error">{folderError()}</p>
              <button class="btn" onClick={() => void loadFolder()}>Try again</button>
            </State>
          }>
            <Show when={folder()} fallback={
              <For each={Array.from({ length: 8 })}>{() => <div class="cols waiting"><div class="skeleton" /><div /><div /><div /></div>}</For>
            }>
              <Show when={entries().length} fallback={
                <State>
                  <Show when={found() || filter()} fallback={
                    <>
                      <h2>This folder is empty</h2>
                      <p>{!writable() ? "Files that are added to it show here." : coarse() ? "Files are encrypted on this device before they are sent." : "Drop files anywhere here. They are encrypted on this device before they are sent."}</p>
                      <Show when={writable()}>
                        <div class="actions">
                          <button class="btn primary" onClick={() => pick.click()}>Upload files</button>
                          <button class="btn" onClick={() => setNaming("folder")}>New folder</button>
                        </div>
                      </Show>
                    </>
                  }>
                    <h2>No name matches</h2>
                    <p>{found() ? "The search looks at names in the whole vault, not inside files." : "The filter looks at names in this folder."}</p>
                    <button class="btn" onClick={() => (setQuery(""), setFilter(""))}>{found() ? "Clear the search" : "Clear the filter"}</button>
                  </Show>
                </State>
              }>
                <Show when={!grid()} fallback={
                  <div class="rows" style={{ height: `${Math.ceil(entries().length / across()) * TILE.h + 16}px` }}>
                    <For each={ids()}>
                      {(id) => {
                        const s = rowOf(id);
                        return (
                        <div {...common(s.entry, s.index)} class="tile" classList={{ focus: focus() === s.index, saving: s.entry.saving }}
                          style={{ transform: `translate(${8 + (s.index % across()) * TILE.w}px, ${8 + Math.floor(s.index / across()) * TILE.h}px)` }}>
                          <div class="pic"><Picture entry={s.entry} role="thumbnail" /></div>
                          <div class="name">
                            <span class="cut grow">{s.entry.name}</span>
                            <Show when={s.entry.kind === "file"}><Strip flags={evidence(s.entry)} /></Show>
                            <More entry={s.entry} index={s.index} />
                          </div>
                        </div>
                        );
                      }}
                    </For>
                  </div>
                }>
                  <div class="head cols">
                    <Header by="name" label="Name" />
                    <span>Evidence</span>
                    <Header by="size" label="Size" class="right" />
                    <Header by="time" label="Modified" class="right when" />
                    <Show when={coarse()}><span /></Show>
                  </div>
                  <div class="rows" style={{ height: `${entries().length * row()}px`, opacity: searching() ? 0.6 : 1 }}>
                    <For each={ids()}>
                      {(id) => {
                        const s = rowOf(id);
                        const f = () => facts[key(s.entry)];
                        return (
                          <div {...common(s.entry, s.index)} class="item cols" classList={{ focus: focus() === s.index, saving: s.entry.saving }}
                            style={{ transform: `translateY(${s.index * row()}px)`, height: `${row()}px` }}>
                            <div class="name">
                              <Show when={s.entry.media} fallback={<Icon name={s.entry.kind} />}>
                                <Picture entry={s.entry} role="thumbnail" class="thumb" />
                              </Show>
                              <span class="cut">{s.entry.name}</span>
                              <Show when={found()}><span class="cut dim small">{s.entry.path!.slice(0, -s.entry.name.length)}</span></Show>
                              <Show when={s.entry.similar}><span class="mark similar" title="Another name here differs only in case or accents">similar names</span></Show>
                              <Show when={s.entry.saving}><span class="small dim">Saving</span></Show>
                              <Show when={moved(s.entry)}>{(j) => <span class="small stalled cut">{j().reason || j().state}</span>}</Show>
                            </div>
                            <span><Show when={s.entry.kind === "file"}><Strip flags={evidence(s.entry)} /></Show></span>
                            <span class="right dim">{s.entry.kind === "file" ? (f()?.error ? "unreadable" : size(f()?.size)) : ""}</span>
                            <span class="right dim when cut">{time(f()?.mtimeMs)}</span>
                            <More entry={s.entry} index={s.index} />
                          </div>
                        );
                      }}
                    </For>
                  </div>
                </Show>
              </Show>
            </Show>
          </Show>
        </div>
        <Show when={panel()}>
          <Panel entry={one()} count={picked().length} onClose={() => (setPanel(false), content.focus())} onVersions={() => setVersions(one())}
            onRename={() => setNaming(one())} onMove={() => setMoving([one()!.id])} onTrash={() => trash([one()!])} writable={writable()} />
        </Show>
      </div>
      <Show when={context()} keyed>
        {(at) => <Menu label="Actions" at={at} items={choices()} onSelect={act} onClose={() => setContext(null)} />}
      </Show>
      <Show when={naming()} keyed>
        {(n) =>
          n === "folder" ? (
            <NameDialog title="New folder" value="" button="Create" onClose={() => (setNaming(null), content.focus())} onSave={newFolder} />
          ) : (
            <NameDialog title="Rename" value={n.name} button="Rename" onClose={() => (setNaming(null), content.focus())} onSave={(name) => rename(n, name)} />
          )
        }
      </Show>
      <Show when={moving()}>
        <FolderPicker title={`Move ${plural(moving()!.length, "item")}`} button="Move here" exclude={moving()!} onClose={() => setMoving(null)}
          onPick={(to) => { const ids = moving()!; setMoving(null); move(ids, to); }} />
      </Show>
      <Show when={versions()} keyed>{(e) => <Versions entry={e} onClose={() => setVersions(null)} />}</Show>
      <Show when={clash()} keyed>
        {(c) => <CollisionDialog clash={c.clash} left={c.left} onChoice={c.done} onCancel={() => c.done("cancel", false)} />}
      </Show>
      <Show when={refusal()}>
        <Dialog title="Some items were not uploaded" onClose={() => setRefusal(null)} footer={<button class="btn primary" onClick={() => setRefusal(null)}>Close</button>}>
          <ul class="table">
            <For each={refusal()!.invalid}>{(x) => <li class="line"><span class="grow cut">{x.name}</span><span class="dim">{x.reason}</span></li>}</For>
            <For each={refusal()!.duplicates}>{(x) => <li class="line"><span class="grow cut">{x}</span><span class="dim">Another chosen file has this name</span></li>}</For>
            <For each={refusal()!.unreadable}>{(x) => <li class="line"><span class="grow cut">{x}</span><span class="dim">The browser could not read it</span></li>}</For>
          </ul>
        </Dialog>
      </Show>
    </>
  );
}
