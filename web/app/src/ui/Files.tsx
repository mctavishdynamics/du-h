// The file browser: list or grid of one folder, selection, keyboard,
// upload with preflight, and the preview panel.

import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import type { ContentCoverage, Entry } from "../core/types";
import { dropped, picked, settleMove } from "./intake";
import { coarse, covering, evidence, Icon, IconButton, Menu, Name, State, roomy, Strip, worst, Dialog, narrow, type Choice } from "./parts";
import { Panel, Versions } from "./Panel";
import { STATES } from "./Pages";
import { UploadingHere } from "./Uploading";
import { Viewer } from "./Viewer";
import { elsewhere, ToVault } from "./Shares";
import {
  arriving, attempt, change, core, downloadItems, edit, edited, epoch, facts, folder, folderError, folderId, go, indexing, jobs, key, loadFolder,
  loadingFolder, offline, onLock, openFolder, places, remade, say, setPreviewed, setSought, sought, title, vault, visits, wantFacts,
} from "./store";
import { ago, plain, plural, size, time, unindexed } from "./format";

// -- thumbnails ------------------------------------------------------------------------

const pictures = new Map<string, string>();
onLock(() => {
  for (const u of pictures.values()) URL.revokeObjectURL(u);
  pictures.clear();
});

/** A preview picture, asked for while its item is in view only. */
export function Picture(p: { entry: Entry; role: string; class?: string; again?: number; onState?: (s: string) => void }) {
  // A picture that was made again has a name of its own.
  const id = createMemo(() => `${p.entry.version}/${p.role}/${remade[p.entry.version ?? ""] ?? 0}`);
  const [url, setUrl] = createSignal(pictures.get(id()) ?? "");
  createEffect(
    // A preview may be made after its file shows: a change asks again.
    on([id, epoch, () => p.again], ([k], before) => {
      const have = pictures.get(k);
      // The earlier picture of the same version stays until the new one is here.
      if (have || before?.[0].split("/")[0] !== k.split("/")[0]) setUrl(have ?? "");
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
    const inside = new Map<string | null, any[]>();
    for (const f of folders) inside.set(f.parent, [...(inside.get(f.parent) ?? []), f]);
    const add = (parent: string | null, depth: number) => {
      for (const f of inside.get(parent) ?? []) {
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

/** What an earlier look at a folder left: where it was scrolled, and the item
 *  that had the focus. */
type Sort = { by: "name" | "size" | "time"; down: boolean };
function savedSort(): Sort {
  const [by, way] = (localStorage.getItem("sort") ?? "").split(" ");
  return by === "size" || by === "time" || by === "name" ? { by, down: way === "down" } : { by: "name", down: false };
}

/** Uploads that show in their folder at once; the others are counted. */
const ARRIVING = 12;

export function Files(p: { onMenu: () => void; recent?: boolean }) {
  const [selected, setSelected] = createSignal<Set<string>>(new Set<string>());
  const [grid, setGrid] = createSignal(localStorage.getItem("view") === "grid");
  const [panel, setPanel] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [found, setFound] = createSignal<{ entries: Entry[]; total: number; coverage?: { indexed: number; total: number; content?: ContentCoverage } } | null>(null);
  const [inside, setInside] = createSignal(false);
  /** Nothing before a header is pressed: the best match, or the newest. */
  const [foundSort, setFoundSort] = createSignal<Sort | null>(null);
  /** With a finger: a tap adds an item to the selection. */
  const [picking, setPicking] = createSignal(false);
  const [viewing, setViewing] = createSignal<string | null>(null);
  const [searching, setSearching] = createSignal(false);
  const [sort, setSort] = createSignal<Sort>(savedSort());
  const [naming, setNaming] = createSignal<"folder" | Entry | null>(null);
  const [moving, setMoving] = createSignal<string[] | null>(null);
  /** What goes to another vault. */
  const [leavingTo, setLeavingTo] = createSignal<string[] | null>(null);
  const [versions, setVersions] = createSignal<Entry | null>(null);
  const [context, setContext] = createSignal<{ x: number; y: number } | null>(null);
  /** The folder that a drag points at, by its id, or null without a drag. */
  const [dropping, setDropping] = createSignal<{ id: string; name: string; moves: boolean } | null>(null);
  const [top, setTop] = createSignal(0);
  const [box, setBox] = createSignal({ w: 800, h: 600 });
  let content!: HTMLDivElement;
  let list: HTMLDivElement | undefined;
  /** The list takes the keyboard; without rows, what stands in its place. */
  const lift = () => (clearTimeout(lifted), (lifted = window.setTimeout(() => setPointing(false), 1500)));
  const takeFocus = () => (list?.isConnected ? list : content).focus({ preventScroll: true });
  let search!: HTMLInputElement;
  let pick!: HTMLInputElement;
  let pickFolder!: HTMLInputElement;

  const spot = () => (p.recent ? "recent" : folderId());
  const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
  const sorted = createMemo(() => {
    const hits = found()?.entries;
    const base = hits ? edited(hits) : (folder()?.entries ?? []);
    const order = hits || p.recent ? foundSort() : sort();
    if (p.recent && !hits) return [];
    if (!order) return base;
    const { by, down } = order;
    const value = (e: Entry) => (by === "size" ? facts[key(e)]?.size : facts[key(e)]?.mtimeMs) ?? -1;
    return [...base].sort((a, b) => {
      if (a.kind !== b.kind) return a.kind === "folder" ? -1 : 1;
      const o = by === "name" ? collator.compare(a.name, b.name) : value(a) - value(b);
      return down ? -o : o;
    });
  });
  /** The pointer is over the list, and aims at a row. */
  const [pointing, setPointing] = createSignal(false);
  let lifted = 0;
  onCleanup(() => clearTimeout(lifted));
  /** Files on their way into the open folder. */
  const coming = () => (found() || p.recent ? [] : (arriving().get(folderId()) ?? []));
  const order = () => (found() || p.recent ? foundSort() : sort());
  /** The files on their way, one by one up to a number, and the rows below
   *  them. An upload stays on its way until the folder was read with it. While
   *  uploads end under the pointer no row moves: a file takes the place that
   *  gets free above the others, or follows the last one, and all are in
   *  order once the pointer has left. */
  interface Layout { at: string; slots: string[]; more: number; pad: number; still: boolean; rows: Entry[] }
  const above = (l: Layout) => l.slots.length + (l.more ? 1 : 0) + l.pad;
  const layout = createMemo((last: Layout): Layout => {
    const now = sorted();
    const at = `${spot()} ${visits()} ${JSON.stringify(order())} ${!!found()}`;
    const moving = new Set(coming().map((j) => j.id));
    const before = last.at === at ? last : { at, slots: [], more: 0, pad: 0, still: false, rows: now };
    const still = pointing() && (before.still || moving.size + before.slots.length > 0);
    const had = new Set(still ? before.rows.map((e) => e.id) : []);
    const slots = before.slots.filter((id) => {
      const j = jobs[id];
      if (!j || moving.has(id)) return !!j;
      if (j.state === "complete" && (j.revision ?? 0) > (folder()?.head ?? 0)) return true;
      // What became no new row, such as a version of another, keeps its place.
      return still && (!j.item || had.has(j.item) || !now.some((e) => e.id === j.item));
    });
    for (const id of moving) if (slots.length < ARRIVING && !slots.includes(id)) slots.push(id);
    const next: Layout = { at, slots, more: moving.size - slots.filter((id) => moving.has(id)).length, pad: 0, still, rows: now };
    if (!still) return next;
    const left = new Map(now.map((e) => [e.id, e]));
    const rows = before.rows.flatMap((e) => left.get(e.id) ?? []);
    const files: Entry[] = [];
    // The folder can be read with a file before its upload says that it
    // ended. It has its row among those on their way until then.
    const names = new Set(coming().map((j) => j.name));
    now.forEach((e, i) => {
      if (had.has(e.id) || (e.kind === "file" && names.has(e.name))) return;
      // A new folder is the work of a person, who looks for it in its place.
      const after = e.kind === "folder" ? now.slice(i + 1).find((x) => had.has(x.id)) : undefined;
      if (after) rows.splice(rows.indexOf(after), 0, e);
      else files.push(e);
    });
    const free = Math.max(0, above(before) - above(next));
    next.pad = Math.max(0, free - files.length);
    next.rows = [...files.slice(0, free), ...rows, ...files.slice(free)];
    return next;
  }, { at: "", slots: [], more: 0, pad: 0, still: false, rows: [] });
  const entries = createMemo(() => layout().rows);
  /** A place in the list belongs to its item: sorting and changes by other
   *  devices move it along. When the item is gone, its row stays the place. */
  const place = () => {
    const [at, setAt] = createSignal<{ id?: string; row: number }>({ row: 0 });
    const index = createMemo(() => {
      const a = at();
      const list = entries();
      const i = a.id ? list.findIndex((e) => e.id === a.id) : -1;
      if (i >= 0) a.row = i;
      return i >= 0 ? i : Math.max(0, Math.min(a.row, list.length - 1));
    });
    return [index, (row: number) => setAt({ id: entries()[row]?.id, row })] as const;
  };
  const [focus, setFocus] = place();
  const [anchor, setAnchor] = place();
  /** An empty folder has its own upload button, the only primary one. */
  const bare = () => writable() && !!folder() && !entries().length && !found() && !p.recent && !above(layout());
  const chosen = () => entries().filter((e) => selected().has(e.id));
  const one = () => (chosen().length === 1 ? chosen()[0] : null);

  // Opening the folder that is open already leaves the search, too.
  createEffect(on([folderId, visits], () => {
    setSelected(new Set<string>());
    setPicking(false);
    setQuery("");
    setFound(null);
    setFocus(0);
    setAnchor(0);
    content?.scrollTo(0, places.get(spot())?.top ?? 0);
  }));
  // Once the folder is read, the place of the last look, or the item that the
  // owner looks for.
  let settled = "";
  createEffect(on([folder, sought, entries], ([f, want]) => {
    if (found() || p.recent || !f || f.id !== folderId() || !entries().length) return;
    if (want) {
      const i = entries().findIndex((e) => e.id === want);
      if (i < 0) return;
      settled = `${f.id} ${visits()}`;
      setSought("");
      setSelected(new Set([want]));
      setFocus(i);
      setAnchor(i);
      requestAnimationFrame(() => (reveal(i), takeFocus()));
      return;
    }
    if (settled === `${f.id} ${visits()}`) return;
    settled = `${f.id} ${visits()}`;
    const at = places.get(f.id);
    if (!at) return;
    const i = entries().findIndex((e) => e.id === at.item);
    if (i >= 0) (setFocus(i), setAnchor(i));
    requestAnimationFrame(() => content.scrollTo(0, at.top));
  }));
  const remember = () => {
    if (!found() && folder()?.id === folderId()) places.set(spot(), { top: content.scrollTop, item: entries()[focus()]?.id });
  };
  // Sorting by facts needs those of every file.
  createEffect(() => (found() || p.recent ? foundSort()?.by ?? "name" : sort().by) !== "name" && wantFacts(found()?.entries ?? folder()?.entries ?? []));

  // -- search: results update as the owner types -----------------------------
  let searchCount = 0;
  const indexShown = createMemo(() => indexing().shown);
  createEffect(on(query, () => setFoundSort(null), { defer: true }));
  createEffect(on([query, folder, inside, epoch, () => p.recent, indexShown], ([q]) => {
    const mine = ++searchCount;
    if (!q.trim() && !p.recent) {
      setFound(null);
      setSearching(false);
      return;
    }
    setSearching(true);
    const t = setTimeout(async () => {
      const r = await (q.trim() ? core.call("search", { query: q, ...(inside() && !p.recent ? { under: folderId() } : {}) }) : core.call("recent")).catch(() => null);
      if (mine !== searchCount) return;
      setFound(r);
      setSearching(false);
    }, q.trim() ? 120 : 0);
    onCleanup(() => clearTimeout(t));
  }));

  // -- the window of rows ------------------------------------------------------
  const rem = () => parseFloat(getComputedStyle(document.documentElement).fontSize);
  const [unit, setUnit] = createSignal(13);
  const row = () => Math.round(Math.max(roomy() ? 44 : 0, unit() * (32 / 13)));
  /** Tiles follow the text size, as the theme gives them. */
  const tile = createMemo(() => ({ w: Math.round((unit() * 176) / 13), h: Math.round((unit() * 184) / 13) }));
  const across = () => (grid() ? Math.max(1, Math.floor((box().w - 16) / tile().w)) : 1);
  const lineH = () => (grid() ? tile().h : row());
  /** What stands above the rows. */
  const lead = () => above(layout()) * row();
  const shown = createMemo(() => {
    const over = 6;
    const from = Math.max(0, top() - lead());
    const first = Math.max(0, Math.floor(from / lineH()) - over) * across();
    const count = (Math.ceil(box().h / lineH()) + 2 * over) * across();
    const out = entries().slice(first, first + count).map((entry, i) => ({ entry, index: first + i }));
    // Assistive technology follows the row with the focus, wherever it is.
    const f = focus();
    if (entries()[f] && (f < first || f >= first + count)) out.push({ entry: entries()[f], index: f });
    return out;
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
    const o = new ResizeObserver(() => {
      setBox({ w: content.clientWidth, h: content.clientHeight });
      setUnit(rem());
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
    const y = Math.floor(i / across()) * lineH() + lead();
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
  createEffect(on(picking, (on) => {
    if (on) history.pushState({ ...history.state, picking: true }, "");
    else if (history.state?.picking) history.back();
  }, { defer: true }));
  const back = () => {
    if (panel() && !history.state?.panel && covering()) setPanel(false);
    if (picking() && !history.state?.picking) setPicking(false);
    if (viewing() && !history.state?.viewing) setViewing(null);
  };
  const pictures = () => entries().filter((e) => e.media === "image-previews" && !e.saving);
  const view = (id: string) => {
    if (!viewing()) history.pushState({ ...history.state, viewing: true }, "");
    setViewing(id);
    setSelected(new Set([id]));
    const i = entries().findIndex((e) => e.id === id);
    if (i >= 0) (setFocus(i), setAnchor(i), reveal(i));
  };
  const endView = () => {
    setViewing(null);
    if (history.state?.viewing) history.back();
    requestAnimationFrame(takeFocus);
  };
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
      id: newId, name, kind: "folder", version: null, revision: 0, versions: 0, similar: false, conflict: false, media: null, saving: true,
    };
    void edit(
      // A new reading may know the folder before the service has stored it.
      (rows, at) => (at !== parent ? rows : [...rows.filter((r) => r.id !== newId), row]),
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
    setPicking(false);
    void saved.then((ok) => ok && vault() && say(
      list.length === 1 ? `${list[0].name} is in the trash.` : `${list.length} items are in the trash.`,
      () => void attempt(() => change("untrashItem", { ids, keepBoth: true })),
    ));
  };
  const move = async (ids: string[], to: string) => {
    // A slip while clicking drags a folder onto itself.
    if ((to === folderId() && !found()) || ids.includes(to)) return;
    // Taken by their identifiers: the names that the list shows.
    const items = entries().filter((e) => ids.includes(e.id));
    await attempt(async () => {
      const go = items.length === ids.length ? await settleMove(items, to) : { ids, keepBoth: [] };
      if (!go) return;
      const skipped = ids.length - go.ids.length;
      const left = skipped ? ` ${plural(skipped, "item")} stayed.` : "";
      if (!go.ids.length) return void say("Nothing was moved.");
      setSelected(new Set<string>());
      setPicking(false);
      const ok = await edit(without(go.ids, to), () => core.call("moveItem", { ...go, folder: to }));
      if (ok) say(`Moved ${plural(go.ids.length, "item")}.${left}`);
    });
  };

  const fromInput = (list: FileList | null) => void picked(list, folderId());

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
    if (e.target !== content && e.target !== list) return;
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
    const some = chosen().length ? chosen() : at ? [at] : [];
    if (e.key === "Enter" && at) open(at);
    else if (e.key === " " && at) {
      setSelected(new Set([at.id]));
      // Once more shows a picture over the whole window.
      if (panel() && at.media === "image-previews") view(at.id);
      else setPanel((x) => !x);
    } else if (e.key === "F2" && some.length === 1 && writable()) setNaming(some[0]);
    else if (e.key === "Delete" && some.length && writable()) trash(some);
    else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") setSelected(new Set(entries().map((x) => x.id)));
    else if (e.key === "Escape") {
      if (panel()) setPanel(false);
      else if (query()) setQuery("");
      else setSelected(new Set<string>());
    } else if (e.key === "Backspace" && !p.recent) {
      const path = folder()?.path ?? [];
      if (path.length) void openFolder(path.at(-2)?.id ?? vault()!.root);
    } else return;
    e.preventDefault();
  };

  const act = (id: string) => {
    const list = chosen();
    const e = list[0];
    if (!e) return;
    if (id === "open") open(e);
    else if (id === "download") void downloadItems(list);
    else if (id === "pick") setPicking(true);
    else if (id === "rename") setNaming(e);
    else if (id === "move") setMoving(list.map((x) => x.id));
    else if (id === "vault") setLeavingTo(list.map((x) => x.id));
    else if (id === "versions") setVersions(e);
    else if (id === "trash") trash(list);
    else if (id === "reveal") void openFolder(e.parent!, e.id);
  };
  const choices = (): Choice[] => {
    const list = chosen();
    const out: Choice[] = [];
    if (list.length === 1) out.push({ id: "open", label: list[0].kind === "folder" ? "Open" : "Preview" });
    if (found() && list.length === 1) out.push({ id: "reveal", label: "Show in folder" });
    if (coarse() && !picking()) out.push({ id: "pick", label: "Select" });
    if (list.length) out.push({ id: "download", label: "Download", icon: "download" });
    if (list.length === 1 && list[0].kind === "file") out.push({ id: "versions", label: "Version history" });
    if (writable()) {
      if (list.length === 1) out.push({ id: "rename", label: "Rename", rule: true });
      out.push({ id: "move", label: "Move to a folder" }, ...(elsewhere() ? [{ id: "vault", label: "Move to another vault" }] : []), { id: "trash", label: "Move to trash", icon: "trash", danger: true });
    }
    return out;
  };

  // -- dropping: on a folder row, or anywhere else into the open folder ---------------
  const ITEMS = "application/x-drive-items";
  /** What a drag in this page moves; a page may not read it from the event
   *  before the drop. */
  let dragged: string[] = [];
  const over = (e: DragEvent, row?: Entry) => {
    const types = e.dataTransfer?.types ?? [];
    const moves = types.includes(ITEMS);
    // The nearest place that takes the drop says so; a file never does.
    if (e.defaultPrevented || !(moves ? row : types.includes("Files")) || !writable()) return;
    if (moves && dragged.includes(row!.id)) return void setDropping(null);
    e.preventDefault();
    e.dataTransfer!.dropEffect = moves ? "move" : "copy";
    const to = row ?? { id: folderId(), name: folder()?.path.at(-1)?.name ?? title() };
    if (dropping()?.id !== to.id) setDropping({ id: to.id, name: to.name, moves });
  };
  const drop = (e: DragEvent, into?: string) => {
    if (e.defaultPrevented) return;
    e.preventDefault();
    setDropping(null);
    const inner = e.dataTransfer?.getData(ITEMS);
    if (inner) {
      if (into) void move(JSON.parse(inner), into);
      return;
    }
    const items = [...(e.dataTransfer?.items ?? [])];
    if (!items.some((i) => i.kind === "file")) return;
    if (!writable()) return void say(offline() ? "The service is unreachable." : "This device may not add files.");
    void dropped(items, into ?? folderId());
  };

  const label = (e: Entry) => {
    const f = facts[key(e)];
    if (e.kind === "folder") return `Folder ${e.name}${e.saving ? ", saving" : ""}`;
    return `${worst(evidence(e))}. ${e.name}, ${size(f?.size)}, ${time(f?.mtimeMs)}${e.similar ? ", similar names in this folder" : ""}${e.conflict ? ", conflict: another device changed the same file" : ""}`;
  };
  const common = (e: Entry, i: number) => ({
    id: `row-${i}`,
    role: "option" as const,
    "aria-selected": selected().has(e.id),
    "aria-label": label(e),
    "aria-posinset": i + 1,
    "aria-setsize": entries().length,
    draggable: writable(),
    onClick: (x: MouseEvent) => {
      if (picking()) {
        setSelected((s) => {
          const n = new Set(s);
          if (!n.delete(e.id)) n.add(e.id);
          return n;
        });
        setFocus(i);
        return;
      }
      click(x, i);
      if (coarse()) open(e);
    },
    onDblClick: () => !picking() && open(e),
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
      const ids = (dragged = selected().has(e.id) ? [...selected()] : [e.id]);
      x.dataTransfer!.setData("application/x-drive-items", JSON.stringify(ids));
      x.dataTransfer!.effectAllowed = "move";
    },
    onDragOver: (x: DragEvent) => {
      if (e.kind === "folder") over(x, e);
    },
    onDrop: (x: DragEvent) => {
      if (e.kind === "folder") drop(x, e.id);
    },
  });

  /** The actions of one row for a finger, which has no second button. */
  const More = (m: { entry: Entry; index: number }) => (
    <Show when={coarse() && !picking()}>
      <button class="btn quiet icon more" aria-label={`Actions for ${m.entry.name}`}
        style={grid()
          ? { transform: `translate(${8 + ((m.index % across()) + 1) * tile().w - 56}px, ${8 + (Math.floor(m.index / across()) + 1) * tile().h - 56}px)` }
          : { transform: `translateY(${m.index * row()}px)`, height: `${row()}px`, right: "calc(var(--edge) - 12px)" }}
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

  const Header = (h: { by: Sort["by"]; label: string; class?: string }) => (
    <button
      class={h.class}
      aria-label={`Sort by ${h.label}${order()?.by === h.by ? `, now ${order()!.down ? "descending" : "ascending"}` : ""}`}
      onClick={() => {
        const s = order();
        const next = { by: h.by, down: s?.by === h.by ? !s.down : h.by !== "name" };
        if (found() || p.recent) return void setFoundSort(next);
        setSort(next);
        localStorage.setItem("sort", `${next.by} ${next.down ? "down" : "up"}`);
      }}
    >
      {h.label}
      {order()?.by === h.by ? (order()!.down ? " ↓" : " ↑") : ""}
    </button>
  );

  /** A file on its way: no item yet, so nothing can be done with it here. */
  const Arriving = (a: { id: string }) => {
    const j = () => jobs[a.id];
    return (
      <Show when={j()}>
        {(j) => (
          <li class="arriving cols" style={{ height: `${row()}px` }}>
            <div class="name">
              <Icon name="upload" />
              <Name text={j().name} />
            </div>
            <span class="small now cut" classList={{ stalled: ["blocked", "waitingForNetwork"].includes(j().state) || !!j().conflict, failedText: j().state === "failed" }} title={j().reason}>
              {j().state === "transferring" && j().done && j().size ? `${Math.floor((100 * j().done) / j().size)}% sent` : STATES[j().state]}{j().reason ? `: ${j().reason}` : ""}
            </span>
            <span class="right dim size">{size(j().size)}</span>
          </li>
        )}
      </Show>
    );
  };

  const path = () => folder()?.path ?? [];
  const between = (): Choice[] => {
    const l = !path().length ? [] : narrow() ? [{ id: vault()!.root, name: title() }, ...path().slice(0, -1)] : path().slice(0, -2);
    return l.map((c) => ({ id: c.id, label: c.name, icon: c.id === vault()!.root ? "vault" : "folder" }));
  };
  const Crumb = (c: { id: string; name: string; here?: boolean }) => (
    <button class="cut" classList={{ here: c.here }} title={c.name} aria-current={c.here ? "page" : undefined} onClick={() => void openFolder(c.id)}>{c.name}</button>
  );

  return (
    <div
      class="files"
      onDragOver={(e) => over(e)}
      onDragLeave={(e) => !e.currentTarget.contains(e.relatedTarget as Node | null) && setDropping(null)}
      onDragEnd={() => setDropping(null)}
      onDrop={(e) => drop(e)}
    >
      <h1 class="sr">{p.recent ? "Recent" : (path().at(-1)?.name ?? title())}</h1>
      <div class="bar tools">
        <IconButton class="menubtn" icon="menu" label="Vault menu" onClick={p.onMenu} />
        <Show when={!p.recent} fallback={<h2 class="crumbs plain">Recent</h2>}>
          <nav class="crumbs" aria-label="Folder path">
            <Show when={!path().length || !narrow()}>
              <Crumb id={vault()!.root} name={title()} here={!path().length} />
            </Show>
            <Show when={between().length}>
              <Show when={!narrow()}><span aria-hidden="true">/</span></Show>
              <Menu label="Folders above" items={between()} onSelect={(id) => void openFolder(id)} trigger={(t) => (
                <button {...t} class="above" aria-label="Folders above" title="Folders above">…</button>
              )} />
            </Show>
            <For each={path().slice(narrow() ? -1 : -2)}>
              {(c) => (
                <>
                  <span aria-hidden="true">/</span>
                  <Crumb id={c.id} name={c.name} here={c.id === path().at(-1)!.id} />
                </>
              )}
            </For>
          </nav>
        </Show>
        <Show when={chosen().length && !picking()}>
          <Menu label="Actions for the selection" items={choices()} onSelect={act} trigger={(t) => (
            <button {...t} class="btn">{chosen().length === 1 ? "Actions" : `${chosen().length} selected`}</button>
          )} />
        </Show>
        <Show when={!p.recent}>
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
        </Show>
        <input ref={search} class="input search" type="search" placeholder="Search this vault" aria-label="Search names and content in this vault" value={query()} onInput={(e) => setQuery(e.currentTarget.value)}
          onKeyDown={(e) => {
            if (e.key === "Escape") (setQuery(""), takeFocus());
            if (e.key === "ArrowDown" || e.key === "Enter") (e.preventDefault(), takeFocus());
          }} />
        <IconButton icon={grid() ? "list" : "grid"} label={grid() ? "Show as list" : "Show as grid"} onClick={() => (setGrid(!grid()), localStorage.setItem("view", grid() ? "grid" : "list"))} />
        <input ref={pick} type="file" multiple hidden onChange={(e) => (fromInput(e.currentTarget.files), (e.currentTarget.value = ""))} />
        <input ref={pickFolder} type="file" hidden {...{ webkitdirectory: true }} onChange={(e) => (fromInput(e.currentTarget.files), (e.currentTarget.value = ""))} />
      </div>
      <Show when={picking()}>
        <div class="bar picking" role="group" aria-label="Selection">
          <span class="grow" role="status">{plural(chosen().length, "item")} selected</span>
          <Menu label="Actions for the selection" items={choices().filter((c) => c.id !== "open")} onSelect={act} trigger={(t) => (
            <button {...t} class="btn" disabled={!chosen().length}>Actions</button>
          )} />
          <button class="btn" onClick={() => (setPicking(false), setSelected(new Set<string>()))}>Done</button>
        </div>
      </Show>
      <Show when={query().trim() && found()?.coverage}>
        <div class="bar">
          <span class="grow dim" role="status">
            {found()!.total > found()!.entries.length
              ? `The first ${found()!.entries.length} of ${found()!.total} matches; type more of the name`
              : `${plural(found()!.total, "match", "matches")} on this device`}
            {found()!.coverage!.indexed < found()!.coverage!.total ? `; ${found()!.coverage!.total - found()!.coverage!.indexed} items are not indexed yet` : ""}
            {unindexed(found()!.coverage!.content)}
          </span>
          <Show when={path().length && !p.recent}>
            <label class="check"><input type="checkbox" checked={inside()} onChange={(e) => setInside(e.currentTarget.checked)} /><span>Only in this folder</span></label>
          </Show>
          <button class="btn" onClick={() => setQuery("")}>Clear search</button>
        </div>
      </Show>
      <div class="body">
        <Show when={dropping()}>
          {(to) => <div class="drop-hint"><span class="cut">{to().moves ? "Move" : "Drop to upload"} into {to().name}</span></div>}
        </Show>
        <div
          ref={content}
          class="content"
          tabindex="-1"
          aria-busy={loadingFolder() || searching()}
          onPointerEnter={(e) => e.pointerType !== "touch" && setPointing(true)}
          onPointerLeave={(e) => e.pointerType !== "touch" && setPointing(false)}
          // A finger points only while it is down, and a moment longer.
          onPointerDown={(e) => e.pointerType === "touch" && (clearTimeout(lifted), setPointing(true))}
          onPointerUp={(e) => e.pointerType === "touch" && lift()}
          onPointerCancel={(e) => e.pointerType === "touch" && lift()}
          onScroll={() => (setTop(content.scrollTop), remember())}
          onKeyDown={keydown}
          onClick={(e) => (e.target === content || e.target === list) && !picking() && setSelected(new Set<string>())}
        >
          <Show when={!folderError()} fallback={
            <State>
              <p class="error">{folderError()}</p>
              <button class="btn" onClick={() => void loadFolder()}>Try again</button>
            </State>
          }>
            <Show when={p.recent ? found() : folder()} fallback={
              <For each={Array.from({ length: 8 })}>{() => <div class="cols waiting"><div class="skeleton" /><div /><div /><div /></div>}</For>
            }>
              <Show when={!p.recent && !found()}><UploadingHere /></Show>
              <Show when={(entries().length || above(layout())) && !grid()}>
                <div class="head cols">
                  <Header by="name" label="Name" />
                  <span class="marks">Evidence</span>
                  <Header by="size" label="Size" class="right size" />
                  <Header by="time" label="Modified" class="right when" />
                </div>
              </Show>
              <Show when={above(layout())}>
                <ul aria-label="On their way into this folder">
                  <For each={layout().slots}>{(id) => <Arriving id={id} />}</For>
                  <Show when={layout().more}>
                    <li class="arriving cols" style={{ height: `${row()}px` }}>
                      <button class="name-link" onClick={() => go("transfers")}>{plural(layout().more, "more file")} on the way</button>
                    </li>
                  </Show>
                  <Show when={layout().pad}><li aria-hidden="true" style={{ height: `${layout().pad * row()}px` }} /></Show>
                </ul>
              </Show>
              <Show when={entries().length} fallback={
                <Show when={!above(layout())}>
                <State>
                  <Show when={!found()} fallback={
                    <Show when={query().trim()} fallback={<><h2>No files yet</h2><p>The files that arrived last show here, from every device.</p></>}>
                      <h2>Nothing matches</h2>
                      <p>The search looks at names, at the text of documents and at the tags of pictures, songs and videos {inside() && path().length ? "in this folder and below it" : "in the whole vault"}{unindexed(found()?.coverage?.content)}.</p>
                      <button class="btn" onClick={() => setQuery("")}>Clear the search</button>
                    </Show>
                  }>
                    <h2>This folder is empty</h2>
                    <p>{!writable() ? "Files that are added to it show here." : coarse() ? "Files are encrypted on this device before they are sent." : "Drop files anywhere here. They are encrypted on this device before they are sent."}</p>
                    <Show when={writable()}>
                      <div class="actions">
                        <button class="btn primary" onClick={() => pick.click()}>Upload files</button>
                        <button class="btn" onClick={() => setNaming("folder")}>New folder</button>
                      </div>
                    </Show>
                  </Show>
                </State>
                </Show>
              }>
                <div class="rows" style={{ height: grid() ? `${Math.ceil(entries().length / across()) * tile().h + 16}px` : `${entries().length * row()}px`, opacity: searching() && query() ? 0.6 : 1 }}>
                  <div
                    ref={list}
                    class="list"
                    tabindex="0"
                    role="listbox"
                    aria-multiselectable="true"
                    aria-label={p.recent && !query().trim() ? "Recent files" : found() ? "Search results" : "Files"}
                    aria-activedescendant={`row-${focus()}`}
                    onContextMenu={(x) => {
                      // The menu key and Shift+F10 name the list, not the row.
                      const at = x.target === list && x.button !== 2 && document.getElementById(`row-${focus()}`);
                      if (!at) return;
                      const { left, bottom } = at.getBoundingClientRect();
                      common(entries()[focus()], focus()).onContextMenu(new MouseEvent("contextmenu", { clientX: left + 40, clientY: bottom }));
                      x.preventDefault();
                    }}
                  >
                    <For each={ids()}>
                      {(id) => {
                        const s = rowOf(id);
                        const f = () => facts[key(s.entry)];
                        const classes = () => ({ focus: focus() === s.index, saving: s.entry.saving, target: dropping()?.id === s.entry.id });
                        return (
                          <Show when={!grid()} fallback={
                            <div {...common(s.entry, s.index)} class="tile" classList={classes()}
                              style={{ transform: `translate(${8 + (s.index % across()) * tile().w}px, ${8 + Math.floor(s.index / across()) * tile().h}px)` }}>
                              <Show when={picking() && selected().has(s.entry.id)}><span class="picked"><Icon name="check" /></span></Show>
                              <div class="pic"><Picture entry={s.entry} role="thumbnail" /></div>
                              <div class="name"><Name text={s.entry.name} /></div>
                              <Show when={s.entry.kind === "file"}><div class="under"><Strip flags={evidence(s.entry)} /><Show when={s.entry.conflict}><span class="mark conflict">conflict</span></Show></div></Show>
                            </div>
                          }>
                            <div {...common(s.entry, s.index)} class="item cols" classList={classes()}
                              style={{ transform: `translateY(${s.index * row()}px)`, height: `${row()}px` }}>
                              <div class="name">
                                <Show when={!(picking() && selected().has(s.entry.id))} fallback={<span class="picked"><Icon name="check" /></span>}>
                                  <Show when={s.entry.media} fallback={<Icon name={s.entry.kind} />}>
                                    <Picture entry={s.entry} role="thumbnail" class="thumb" />
                                  </Show>
                                </Show>
                                <Name text={s.entry.name} />
                                <Show when={found()}>
                                  <span class="cut dim small where">
                                    {s.entry.at && s.entry.path === `/${s.entry.name}` ? "" : `${s.entry.path!.slice(0, -s.entry.name.length)} `}{s.entry.at ? `${s.entry.device ? `from ${s.entry.device}, ` : ""}${ago(s.entry.at * 1000)}` : ""}
                                  </span>
                                </Show>
                                <Show when={s.entry.within}><span class="small dim">in its {s.entry.within}</span></Show>
                                <Show when={s.entry.similar}><span class="mark similar" title="Another name here differs only in case or accents">similar names</span></Show>
                                <Show when={s.entry.conflict && s.entry.kind === "file"}><span class="mark conflict" title="Another device changed the same file. Compare the two, then rename or delete this one">conflict</span></Show>
                                <Show when={s.entry.saving}><span class="small dim">Saving</span></Show>
                              </div>
                              <span class="marks"><Show when={s.entry.kind === "file"}><Strip flags={evidence(s.entry)} /></Show></span>
                              <span class="right dim size">{s.entry.kind === "file" ? (f()?.error ? "unreadable" : size(f()?.size)) : ""}</span>
                              <span class="right dim when">{time(f()?.mtimeMs)}</span>
                            </div>
                          </Show>
                        );
                      }}
                    </For>
                  </div>
                  {/* Beside the list, which may hold nothing but its options. */}
                  <Show when={coarse() && !picking()}>
                    <For each={ids()}>
                      {(id) => {
                        const s = rowOf(id);
                        return <More entry={s.entry} index={s.index} />;
                      }}
                    </For>
                  </Show>
                </div>
              </Show>
            </Show>
          </Show>
        </div>
        <Show when={panel()}>
          <Panel entry={one()} count={chosen().length} onClose={() => (setPanel(false), takeFocus())} onView={() => view(one()!.id)} onVersions={() => setVersions(one())}
            onRename={() => setNaming(one())} onMove={() => setMoving([one()!.id])} onTrash={() => trash([one()!])} writable={writable()} />
        </Show>
      </div>
      <Show when={context()} keyed>
        {(at) => <Menu label="Actions" at={at} items={choices()} onSelect={act} onClose={() => setContext(null)} />}
      </Show>
      <Show when={naming()} keyed>
        {(n) =>
          n === "folder" ? (
            <NameDialog title="New folder" value="" button="Create" onClose={() => (setNaming(null), takeFocus())} onSave={newFolder} />
          ) : (
            <NameDialog title="Rename" value={n.name} button="Rename" onClose={() => (setNaming(null), takeFocus())} onSave={(name) => rename(n, name)} />
          )
        }
      </Show>
      <Show when={moving()}>
        <FolderPicker title={`Move ${plural(moving()!.length, "item")}`} button="Move here" exclude={moving()!} onClose={() => setMoving(null)}
          onPick={(to) => { const ids = moving()!; setMoving(null); void move(ids, to); }} />
      </Show>
      <Show when={leavingTo()} keyed>{(ids) => <ToVault ids={ids} onClose={() => (setLeavingTo(null), takeFocus())} />}</Show>
      <Show when={viewing()}>
        <Viewer list={pictures()} at={viewing()!} onGo={view} onClose={endView} />
      </Show>
      <Show when={versions()} keyed>{(e) => <Versions entry={e} onClose={() => setVersions(null)} />}</Show>
    </div>
  );
}
