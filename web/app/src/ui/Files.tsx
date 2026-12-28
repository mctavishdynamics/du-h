// The file browser: a preview with details above, and the folders from the
// vault to the open one as columns below. The last column is the open folder.
// It holds the selection and the keyboard, and takes uploads.

import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import type { ContentCoverage, Entry } from "../core/types";
import { dropped, picked, settleMove } from "./intake";
import { coarse, evidence, Icon, IconButton, kindOf, Menu, Name, narrow, Picker, State, worst, type Choice } from "./parts";
import { Details, FileStage, Versions } from "./Panel";
import { STATES } from "./Pages";
import { UploadingHere } from "./Uploading";
import { Viewer } from "./Viewer";
import { FolderPicker } from "./FolderPicker";
import { FromLink } from "./FromLink";
import { Cells, Column, Halves, inOrder, NameField, Spread, TileFace, tiling, underOf, usePixel, type Sort } from "./Layout";
import { rowHeight } from "./parts";
import { Back, elsewhere, ToVault } from "./Shares";
import { SHARED } from "../core/place";
import { verifyAll, verifying } from "./verifying";
import {
  again, arriving, attempt, backToResults, cameFrom, change, core, downloadItems, edit, edited, endedSearch, epoch, facts, fetches, folder, folderError, folderId, go, indexing, jobs, key, known, loadFolder,
  loadingFolder, look, offline, openFolder, places, say, setSought, sought, title, vault, visits, wantFacts,
} from "./store";
import { plural, size, time, unindexed } from "./format";

function savedSort(): Sort {
  const [by, way] = (localStorage.getItem("sort") ?? "").split(" ");
  return by === "size" || by === "time" || by === "name" ? { by, down: way === "down" } : { by: "name", down: false };
}

interface Dir { id: string; name: string }

/** Uploads that show in their folder at once; the others are counted. */
const ARRIVING = 12;

export function Files(p: { recent?: boolean }) {
  const [selected, setSelected] = createSignal<Set<string>>(new Set<string>());
  const [tiled, setTiled] = createSignal(localStorage.getItem("view") !== "list");
  /** On a narrow window the selected file covers the list. */
  const [cover, setCover] = createSignal(false);
  /** While items are selected among the tiles, all of them stay in place. */
  const [hold, setHold] = createSignal(false);
  const [big, setBig] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [found, setFound] = createSignal<{ entries: Entry[]; total: number; coverage?: { indexed: number; total: number; content?: ContentCoverage } } | null>(null);
  const [inside, setInside] = createSignal(false);
  /** Nothing before a header is pressed: the best match, or the newest. */
  const [foundSort, setFoundSort] = createSignal<Sort | null>(null);
  /** With a finger: a tap adds an item to the selection. */
  const [picking, setPicking] = createSignal(false);
  /** The folder into which a link goes, while its dialog is open. */
  const [linking, setLinking] = createSignal("");
  const [unzipping, setUnzipping] = createSignal<Entry>();
  const [viewing, setViewing] = createSignal<string | null>(null);
  const [searching, setSearching] = createSignal(false);
  const [sort, setSort] = createSignal<Sort>(savedSort());
  const [naming, setNaming] = createSignal<"folder" | Entry | null>(null);
  const [moving, setMoving] = createSignal<Entry[] | null>(null);
  /** What goes to another vault. */
  const [leavingTo, setLeavingTo] = createSignal<string[] | null>(null);
  const [versions, setVersions] = createSignal<Entry | null>(null);
  /** `of` are the items that the menu keeps, and nothing for the selection. */
  const [context, setContext] = createSignal<{ x: number; y: number; of?: Entry[] } | null>(null);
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
  const sorted = createMemo(() => {
    const hits = found()?.entries;
    const base = hits ? edited(hits) : (folder()?.entries ?? []);
    const order = hits || p.recent ? foundSort() : sort();
    if (p.recent && !hits) return [];
    if (!order) return base;
    return inOrder(base, order);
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

  /** The folders from the vault to the open one. While that is read, the way
   *  that is known already shows. */
  const trail = createMemo((last: Dir[]): Dir[] => {
    const root = { id: vault()?.root ?? "", name: title() };
    const f = folder();
    if (f?.id === folderId()) return [root, ...f.path];
    const at = last.findIndex((d) => d.id === folderId());
    if (at >= 0) return last.slice(0, at + 1);
    const inside = known(last.at(-1)?.id ?? "")?.entries.find((e) => e.id === folderId());
    if (inside) return [...last, { id: inside.id, name: inside.name }];
    return folderId() === root.id ? [root] : last.length ? last : [root];
  }, []);
  const above1 = createMemo(() => (p.recent || found() ? [] : trail().slice(0, -1)));
  /** The open folder as an item. The vault itself is none. */
  const openDir = (): Entry | null => {
    const l = trail();
    const d = l.at(-1);
    if (p.recent || l.length < 2 || !d) return null;
    const parent = l.at(-2)!.id;
    return known(parent)?.entries.find((e) => e.id === d.id) ? { ...known(parent)!.entries.find((e) => e.id === d.id)!, name: d.name, parent }
      : { id: d.id, name: d.name, kind: "folder", version: null, revision: 0, versions: 0, similar: false, conflict: false, media: null, parent };
  };
  const own = (e: Entry) => e.parent ?? folderId();

  // Opening the folder that is open already leaves the search, too.
  let opened = "";
  let settled = "";
  createEffect(on([folderId, visits], ([id, n]) => {
    setSelected(new Set<string>());
    setPicking(false);
    setHold(false);
    setCover(false);
    setNaming(null);
    setQuery("");
    setFound(null);
    setFocus(0);
    setAnchor(0);
    content?.scrollTo(0, places.get(spot())?.top ?? 0);
    opened = `${id} ${n}`;
    settle();
  }));
  // Back to results: the same words, and the match that was opened.
  let hit = "";
  createEffect(on(again, (a) => {
    if (a.query === query()) return;
    hit = a.hit;
    setSelected(new Set<string>());
    setQuery(a.query);
  }, { defer: !p.recent && !again().query }));
  createEffect(on(found, (f) => {
    const i = f && hit ? entries().findIndex((e) => e.id === hit) : -1;
    if (f) hit = "";
    if (i < 0) return;
    setSelected(new Set([entries()[i].id]));
    setFocus(i);
    setAnchor(i);
    requestAnimationFrame(() => (reveal(i), takeFocus()));
  }));
  // The open folder is in sight.
  createEffect(on([folderId, () => trail().length], () => requestAnimationFrame(() => content?.parentElement && (content.parentElement.scrollLeft = content.parentElement.scrollWidth))));
  // Once the folder is read, the place of the last look, or the item that the
  // owner looks for.
  const settle = () => {
    const [f, want] = [folder(), sought()];
    // The selection of the place before it goes first.
    if (opened !== `${folderId()} ${visits()}`) return;
    if (found() || p.recent || !f || f.id !== folderId() || !entries().length) return;
    if (want) {
      const i = entries().findIndex((e) => e.id === want);
      if (i < 0) return;
      settled = `${f.id} ${visits()}`;
      setSought("");
      setSelected(new Set([want]));
      setFocus(i);
      setAnchor(i);
      if (entries()[i].kind === "file" && narrow()) setCover(true);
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
  };
  createEffect(on([folder, sought, entries], settle));
  const remember = () => {
    if (!found() && folder()?.id === folderId()) places.set(spot(), { top: content.scrollTop, item: entries()[focus()]?.id });
  };
  // Sorting by facts needs those of every file.
  createEffect(() => (found() || p.recent ? foundSort()?.by ?? "name" : sort().by) !== "name" && wantFacts(found()?.entries ?? folder()?.entries ?? []));

  // -- search: results update as the owner types -----------------------------
  let searchCount = 0;
  const indexShown = createMemo(() => indexing().shown);
  createEffect(on(query, () => {
    setFoundSort(null);
    setHold(false);
  }, { defer: true }));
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
  const [px, measure] = usePixel();
  const row = () => rowHeight(px());
  /** On a narrow window the open folder can show as tiles; else they are above. */
  const grid = () => narrow() && tiled();
  const tiles = () => tiling(box().w, px());
  const across = () => (grid() ? tiles().n : 1);
  const lineH = () => (grid() ? tiles().h + tiles().gap : row());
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
      measure();
    });
    o.observe(content);
    onCleanup(() => o.disconnect());
    const keys = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "f") {
        e.preventDefault();
        search.focus();
        search.select();
      } else if (e.key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey && !(e.target as Element).closest?.("input, textarea, select, [role=dialog], [role=menu]")) {
        e.preventDefault();
        search.focus();
      }
    };
    addEventListener("keydown", keys);
    onCleanup(() => removeEventListener("keydown", keys));
  });
  const reveal = (i: number) => {
    const y = Math.floor(i / across()) * lineH() + lead();
    const pad = grid() ? tiles().edge : row();
    if (y < content.scrollTop) content.scrollTop = y;
    else if (y + lineH() + pad > content.scrollTop + content.clientHeight) content.scrollTop = y + lineH() + pad - content.clientHeight;
  };

  // -- actions ---------------------------------------------------------------------
  const writable = () => !!vault()?.contribute && !offline();
  // Over the list, the file is a place of its own: Back closes it.
  createEffect(on(cover, (open) => {
    if (open && narrow()) history.pushState({ ...history.state, panel: true }, "");
    else if (!open && history.state?.panel) history.back();
  }, { defer: true }));
  createEffect(on(picking, (on) => {
    if (on) history.pushState({ ...history.state, picking: true }, "");
    else if (history.state?.picking) history.back();
  }, { defer: true }));
  const back = () => {
    if (cover() && !history.state?.panel) setCover(false);
    if (picking() && !history.state?.picking) setPicking(false);
    if (viewing() && !history.state?.viewing) setViewing(null);
  };
  /** The files of the list, one after the other. */
  const files = createMemo(() => entries().filter((e) => e.kind === "file" && !e.saving));
  const select = (id: string) => {
    setSelected(new Set([id]));
    setHold(false);
    const i = entries().findIndex((e) => e.id === id);
    if (i >= 0) (setFocus(i), setAnchor(i), reveal(i));
  };
  const view = (id: string) => {
    if (!viewing()) history.pushState({ ...history.state, viewing: true }, "");
    setViewing(id);
    select(id);
  };
  const endView = () => {
    setViewing(null);
    if (history.state?.viewing) history.back();
    requestAnimationFrame(takeFocus);
  };
  addEventListener("popstate", back);
  onCleanup(() => removeEventListener("popstate", back));
  /** The second click of a double click lands on what the first one opened. */
  let openedAt = 0;
  const enter = (id: string, item = "", keep = false) => {
    openedAt = performance.now();
    return void openFolder(id, item, { keep, ...(found() && query().trim() ? { from: query(), hit: item || id } : {}) });
  };
  const open = (e: Entry) => (e.kind === "folder" ? enter(e.id) : view(e.id));
  const up = () => {
    const l = trail();
    if (!found() && !p.recent && l.length > 1) enter(l.at(-2)!.id, l.at(-1)!.id, true);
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
    await free(own(e), name, e.id);
    const [was, parent] = [e.name, own(e)];
    const ok = await edit(
      (rows) => rows.map((r) => (r.id === e.id ? { ...r, name, saving: true } : r)),
      () => core.call("renameItem", { id: e.id, name }),
    );
    if (ok && vault()) say(`${was} is now ${name}.`, async () => {
      await still(parent, [{ id: e.id, name }]);
      await free(parent, was, e.id);
      await change("renameItem", { id: e.id, name: was });
    });
  };
  /** A step is taken back only while its items are as it left them. */
  const still = async (parent: string, items: { id: string; name?: string }[]) => {
    const now = (await look(parent))?.entries ?? [];
    for (const i of items) {
      const e = now.find((x) => x.id === i.id);
      if (!e || (i.name && e.name !== i.name)) throw new Error("it was changed or moved since");
    }
    return now;
  };
  const without = (ids: string[], to?: string) => (rows: Entry[], at?: string) =>
    to && (!at || at === to) ? rows : rows.filter((r) => !ids.includes(r.id));
  const trash = (list: Entry[]) => {
    const ids = list.map((e) => e.id);
    const i = entries().findIndex((e) => ids.includes(e.id));
    if (ids.includes(folderId())) up();
    const saved = edit(without(ids), () => core.call("trashItem", { ids }));
    setSelected(new Set<string>());
    setPicking(false);
    setHold(false);
    setCover(false);
    // The keyboard goes on at the next item.
    if (i >= 0) setFocus(Math.min(i, entries().length - 1));
    void saved.then((ok) => ok && vault() && say(
      list.length === 1 ? `${list[0].name} is in the trash.` : `${list.length} items are in the trash.`,
      () => change("untrashItem", { ids, keepBoth: true }),
    ));
  };
  const move = async (list: Entry[], to: string) => {
    // A slip while clicking drags a folder onto itself.
    const items = list.filter((e) => own(e) !== to && e.id !== to);
    if (!items.length) return;
    await attempt(async () => {
      const go = await settleMove(items, to);
      if (!go) return;
      const skipped = items.length - go.ids.length;
      const left = skipped ? ` ${plural(skipped, "item")} stayed.` : "";
      if (!go.ids.length) return void say("Nothing was moved.");
      setSelected(new Set<string>());
      setPicking(false);
      setHold(false);
      setCover(false);
      const ok = await edit(without(go.ids, to), () => core.call("moveItem", { ...go, folder: to }));
      if (!ok || !vault()) return;
      const moved = items.filter((e) => go.ids.includes(e.id)).map((e) => ({ id: e.id, name: e.name, from: own(e) }));
      say(`Moved ${plural(go.ids.length, "item")}.${left}`, async () => {
        await still(to, moved.map((m) => ({ id: m.id })));
        for (const from of new Set(moved.map((m) => m.from))) {
          const mine = moved.filter((m) => m.from === from);
          await change("moveItem", { ids: mine.map((m) => m.id), keepBoth: [], folder: from });
          // One that got a number beside another has its own name again.
          const now = (await look(from))?.entries ?? [];
          for (const m of mine) if (now.some((e) => e.id === m.id && e.name !== m.name)) await change("renameItem", { id: m.id, name: m.name });
        }
      });
    });
  };
  const newHere = () => {
    if (query()) endSearch();
    setCover(false);
    setNaming("folder");
    requestAnimationFrame(() => content.scrollTo(0, 0));
  };
  const nameIt = (e: Entry) => {
    const i = entries().findIndex((x) => x.id === e.id);
    if (i >= 0) reveal(i);
    setNaming(e);
  };
  const named = () => (setNaming(null), requestAnimationFrame(takeFocus));
  /** The name of an item as a field, where the item stands. */
  const Field = (f: { entry: Entry }) => {
    // The item for as long as the field stands; the last key ends both.
    const e = f.entry;
    return <NameField value={e.name} file={e.kind === "file"} check={(n) => free(own(e), n, e.id)} onSave={(n) => void attempt(() => rename(e, n))} onEnd={named} />;
  };
  const namingId = () => (typeof naming() === "object" ? (naming() as Entry | null)?.id : undefined);

  const fromInput = (list: FileList | null) => void picked(list, folderId());

  // -- selection and keyboard ----------------------------------------------------------
  const range = (a: number, b: number) => new Set(entries().slice(Math.min(a, b), Math.max(a, b) + 1).map((e) => e.id));
  const flip = (id: string) => setSelected((s) => {
    const n = new Set(s);
    if (!n.delete(id)) n.add(id);
    return n;
  });
  /** A click on an item of the open list, in its column or among the tiles. */
  const click = (e: MouseEvent, item: Entry, tile = false) => {
    const i = entries().findIndex((x) => x.id === item.id);
    // The second click of a double click is no click on what is there now.
    if (e.detail > 1 && performance.now() - openedAt < 600) return;
    if (i < 0) return;
    const several = e.shiftKey || e.ctrlKey || e.metaKey || picking();
    if (e.shiftKey) setSelected(range(anchor(), i));
    else if (several) (flip(item.id), setAnchor(i));
    else if (item.kind === "folder") return enter(item.id);
    else (setSelected(new Set([item.id])), setAnchor(i), narrow() && setCover(true));
    setHold(several && (tile || picking()));
    setFocus(i);
    if (tile) reveal(i);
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
      setHold(false);
      if (e.shiftKey) setSelected(range(anchor(), to));
      else if (!(e.ctrlKey || e.metaKey)) {
        setSelected(new Set([entries()[to].id]));
        setAnchor(to);
      }
      reveal(to);
      return;
    }
    const at = entries()[focus()];
    if (e.key === "Enter" && at) open(at);
    else if (e.key === " " && at) at.kind === "file" ? view(at.id) : undefined;
    else if (e.key === "ArrowRight" && at?.kind === "folder") enter(at.id);
    else if (e.key === "ArrowLeft" || e.key === "Backspace") up();
    else if (!shared(e)) return;
    e.preventDefault();
  };
  /** Ended by hand, so that Back does not bring it here. */
  const endSearch = () => (setQuery(""), endedSearch());
  /** The keys that mean the same in the column and among the tiles. */
  const shared = (e: KeyboardEvent) => {
    const at = entries()[focus()];
    const some = chosen().length ? chosen() : at ? [at] : [];
    if (e.key === "F2" && some.length === 1 && writable()) nameIt(some[0]);
    else if (e.key === "Delete" && some.length && writable()) trash(some);
    else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") (setSelected(new Set(entries().map((x) => x.id))), setHold(true));
    else if (e.key === "Escape") {
      if (picking()) (setPicking(false), setSelected(new Set<string>()));
      else if (selected().size) (setSelected(new Set<string>()), setHold(false));
      else if (query()) endSearch();
    } else return false;
    return true;
  };

  /** What can be done with the whole vault. */
  const ofVault = (): Choice[] => (offline() || verifying() ? [] : [{ id: "verify-all", label: "Verify all unverified", icon: "check" }]);
  const act = (id: string, list = chosen()) => {
    if (id === "verify-all") return void verifyAll();
    const e = list[0];
    if (!e) return;
    if (id === "open") open(e);
    else if (id === "download") void downloadItems(list);
    else if (id === "pick") setPicking(true);
    else if (id === "rename") nameIt(e);
    else if (id === "move") setMoving(list);
    else if (id === "vault") setLeavingTo(list.map((x) => x.id));
    else if (id === "versions") setVersions(e);
    else if (id === "unzip") setUnzipping(e);
    else if (id === "trash") trash(list);
    else if (id === "reveal") enter(e.parent!, e.id);
  };
  const choices = (list = chosen(), menu = true): Choice[] => {
    const out: Choice[] = [];
    if (!list.length) return out;
    const one = list.length === 1;
    const isOpen = one && list[0].id === folderId();
    if (one && menu && !isOpen) out.push({ id: "open", label: list[0].kind === "folder" ? "Open" : "Full screen", icon: list[0].kind === "folder" ? "folder" : "file", key: list[0].kind === "file" ? "Space" : "" });
    if (menu && coarse() && !picking() && !isOpen) out.push({ id: "pick", label: "Select", icon: "check" });
    out.push({ id: "download", label: "Download", icon: "download" });
    if ((found() || p.recent) && one) out.push({ id: "reveal", label: "Show in folder", icon: "folder" });
    if (one && list[0].kind === "file") out.push({ id: "versions", label: "Version history", icon: "recent" });
    if (writable()) {
      if (one && fetches.unzips && list[0].kind === "file" && /\.zip$/i.test(list[0].name)) out.push({ id: "unzip", label: "Unzip…", icon: "folder" });
      if (one) out.push({ id: "rename", label: "Rename", icon: "pen", key: "F2" });
      out.push({ id: "move", label: "Move to…", icon: "move" });
      if (elsewhere()) out.push({ id: "vault", label: menu ? "Move to another vault" : "Another vault…", icon: "vault" });
      out.push({ id: "trash", label: "Move to trash", icon: "trash", danger: true, rule: true, key: "Del" });
    }
    return out;
  };

  // -- dropping: on a folder row, or anywhere else into the open folder ---------------
  const ITEMS = "application/x-drive-items";
  /** What a drag in this page moves; a page may not read it from the event
   *  before the drop. */
  let dragged: Entry[] = [];
  /** The folders from the vault to one of the columns. */
  const wayTo = (id: string) => {
    const i = trail().findIndex((d) => d.id === id);
    return i < 0 ? [] : trail().slice(0, i + 1).map((d) => d.id);
  };
  const over = (e: DragEvent, row?: Dir, inside = "") => {
    const types = e.dataTransfer?.types ?? [];
    const moves = types.includes(ITEMS);
    // The nearest place that takes the drop says so; a file never does.
    if (e.defaultPrevented || !(moves || types.includes("Files")) || !writable()) return;
    const to = row ?? { id: folderId(), name: trail().at(-1)?.name ?? title() };
    if (moves) {
      // Not where they are, and no folder into itself.
      const way = [...wayTo(inside || to.id), to.id];
      if ((!row && (found() || p.recent)) || dragged.every((d) => own(d) === to.id) || dragged.some((d) => way.includes(d.id))) {
        if (row && !inside) e.stopPropagation();
        return void setDropping(null);
      }
    }
    e.preventDefault();
    e.dataTransfer!.dropEffect = moves ? "move" : "copy";
    if (dropping()?.id !== to.id) setDropping({ id: to.id, name: to.name, moves });
  };
  // A folder opens when a drag rests on it.
  createEffect(on(() => dropping()?.id, (id) => {
    if (!id || id === folderId() || narrow()) return;
    const t = setTimeout(() => dropping()?.id === id && enter(id, "", true), 700);
    onCleanup(() => clearTimeout(t));
  }));
  const drop = (e: DragEvent, into?: string) => {
    if (e.defaultPrevented) return;
    e.preventDefault();
    setDropping(null);
    const inner = e.dataTransfer?.getData(ITEMS);
    if (inner) {
      // What a drag of another tab holds is not known here.
      if (dragged.length) void move(dragged, into ?? folderId());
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
  const menuAt = (x: number, y: number, of?: Entry[]) => {
    setContext(null);
    queueMicrotask(() => setContext({ x, y, of }));
  };
  const drags = (e: Entry) => ({
    draggable: writable(),
    onDragStart: (x: DragEvent) => {
      dragged = selected().has(e.id) ? chosen() : [e];
      x.dataTransfer!.setData(ITEMS, JSON.stringify(dragged.map((d) => d.id)));
      x.dataTransfer!.effectAllowed = "move";
    },
    onDragOver: (x: DragEvent) => {
      if (e.kind === "folder") over(x, e, own(e));
    },
    onDrop: (x: DragEvent) => {
      if (e.kind === "folder" && dropping()?.id === e.id) drop(x, e.id);
    },
  });
  /** What an item of the open list does, in its column and among the tiles. */
  const item = (e: Entry, i: number, tile = false) => ({
    "aria-selected": selected().has(e.id),
    "aria-label": label(e),
    "aria-posinset": i + 1,
    ...drags(e),
    onClick: (x: MouseEvent) => click(x, e, tile),
    onDblClick: () => e.kind === "file" && !picking() && !narrow() && view(e.id),
    onContextMenu: (x: MouseEvent) => {
      x.preventDefault();
      if (!selected().has(e.id)) {
        setSelected(new Set([e.id]));
        setHold(tile || e.kind === "folder");
        setAnchor(entries().findIndex((y) => y.id === e.id));
      }
      setFocus(entries().findIndex((y) => y.id === e.id));
      menuAt(x.clientX, x.clientY);
    },
  });
  const common = (e: Entry, i: number) => ({ id: `row-${i}`, role: "option" as const, "aria-setsize": entries().length, ...item(e, i) });
  /** The same for a folder on the way to the open one, or a tile in it. */
  const beside = (e: Entry) => ({
    ...drags(e),
    onClick: () => (e.kind === "folder" ? enter(e.id, "", true) : enter(own(e), e.id, true)),
    onContextMenu: (x: MouseEvent) => {
      x.preventDefault();
      menuAt(x.clientX, x.clientY, [e]);
    },
  });

  /** The actions of one row for a finger, which has no second button. */
  const More = (m: { entry: Entry; index: number }) => (
    <Show when={coarse() && !picking()}>
      <button class="btn quiet icon more" aria-label={`Actions for ${m.entry.name}`}
        style={grid()
          ? { right: "auto", left: `${tiles().edge + (m.index % across()) * (tiles().w + tiles().gap) + tiles().w - 46}px`, top: `${tiles().edge + Math.floor(m.index / across()) * lineH() + tiles().h - 46}px`, height: "44px" }
          : { top: `${m.index * row()}px`, height: `${row()}px`, right: "2px" }}
        onClick={(x) => {
          x.stopPropagation();
          setFocus(m.index);
          setContext(null);
          // After this tap has ended, or it would count as one outside.
          setTimeout(() => setContext({ x: x.clientX, y: x.clientY, of: [m.entry] }));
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

  // -- what shows ---------------------------------------------------------------------
  const path = () => trail().slice(1);
  const results = () => !!query().trim() && !!found();
  const between = (): Choice[] => {
    const l = narrow() ? trail().slice(0, -1) : trail().slice(1, -2);
    return l.map((c) => ({ id: c.id, label: c.name, icon: c.id === vault()!.root ? "vault" : "folder" }));
  };
  const Crumb = (c: { id: string; name: string; here?: boolean }) => (
    <button class="cut" classList={{ here: c.here, target: dropping()?.id === c.id && !c.here }} title={c.name} aria-current={c.here ? "page" : undefined} onClick={() => enter(c.id, "", !c.here)}
      onDragOver={(e) => over(e, c)} onDrop={(e) => dropping()?.id === c.id && drop(e, c.id)}>{c.name}</button>
  );
  const Way = () => (
    <nav class="crumbs" aria-label="Folder path">
      <Show when={cameFrom()}>
        <button class="cut" title={`Back to the results for ${cameFrom()}`} onClick={backToResults}>Results for “{cameFrom()}”</button>
        <Icon name="right" />
      </Show>
      <Show when={!path().length || !narrow()}>
        <Crumb id={vault()!.root} name={title()} here={!path().length} />
      </Show>
      <Show when={between().length}>
        <Show when={!narrow()}><Icon name="right" /></Show>
        <Menu label="Folders above" items={between()} onSelect={(id) => enter(id, "", true)} trigger={(t) => (
          <button {...t} class="above" aria-label="Folders above" title="Folders above">…</button>
        )} />
      </Show>
      <For each={path().slice(narrow() ? -1 : -2)}>
        {(c) => (
          <>
            <Icon name="right" />
            <Crumb id={c.id} name={c.name} here={c.id === path().at(-1)!.id} />
          </>
        )}
      </For>
    </nav>
  );
  const pickView = (g: boolean) => (setTiled(g), localStorage.setItem("view", g ? "grid" : "list"));
  const Found = () => (
    <>
      <span class="grow" role="status">
        {found()!.total > found()!.entries.length
          ? `The first ${found()!.entries.length} of ${found()!.total} matches; type more of the name`
          : `${plural(found()!.total, "match", "matches")} on this device`}
        {found()!.coverage && found()!.coverage!.indexed < found()!.coverage!.total ? `; ${found()!.coverage!.total - found()!.coverage!.indexed} items are not indexed yet` : ""}
        {unindexed(found()!.coverage?.content)}
      </span>
      <Show when={path().length && !p.recent}>
        <label class="check"><input type="checkbox" checked={inside()} onChange={(e) => setInside(e.currentTarget.checked)} /><span>Only in this folder</span></label>
      </Show>
    </>
  );
  /** Nothing to list, and what to do about it. */
  const Blank = () => (
    <State>
      <Show when={!found()} fallback={
        <Show when={query().trim()} fallback={<><h2>No files yet</h2><p>The files that arrived last show here, from every device.</p></>}>
          <h2>Nothing matches</h2>
          <p>The search looks at names, at the text of documents and at the tags of pictures, songs and videos {inside() && path().length ? "in this folder and below it" : "in the whole vault"}{unindexed(found()?.coverage?.content)}.</p>
          <button class="btn" onClick={endSearch}>Clear the search</button>
        </Show>
      }>
        <h2>This folder is empty</h2>
        <p>{!writable() ? "Files that are added to it show here." : coarse() ? "Files are encrypted on this device before they are sent." : "Drop files anywhere here. They are encrypted on this device before they are sent."}</p>
        <Show when={writable()}>
          <div class="actions">
            <button class="btn primary" onClick={() => pick.click()}>Upload files</button>
            <Show when={fetches.able}><button class="btn" onClick={() => setLinking(folderId())}>From a link</button></Show>
            <button class="btn" onClick={newHere}>New folder</button>
          </div>
        </Show>
      </Show>
    </State>
  );
  const ready = () => !!(p.recent ? found() : folder()?.id === folderId() || (folder() && entries().length));
  /** The one file above, unless the tiles stay for a selection. */
  const file = () => (!hold() && one()?.kind === "file" ? one() : null);
  /** The one folder that is selected and not open: a look into it. */
  const glance = () => (!hold() && one()?.kind === "folder" ? one() : null);
  const [glanced, setGlanced] = createSignal<{ id: string; entries: Entry[] } | null>(null);
  createEffect(on([() => glance()?.id, epoch], ([id]) => {
    if (!id) return void setGlanced(null);
    if (known(id)) setGlanced({ id, entries: known(id)!.entries });
    // Going through folders by key reads the one where it rests.
    const t = setTimeout(async () => {
      const f = await look(id);
      if (f && glance()?.id === id) setGlanced(f);
    }, 120);
    onCleanup(() => clearTimeout(t));
  }));
  const peeked = createMemo(() => (glance() && glanced()?.id === glance()!.id ? inOrder(glanced()!.entries, sort()).map((e) => ({ ...e, parent: glance()!.id })) : []));
  const far = () => !!found() || !!p.recent;
  const place1 = () => (results() ? "Results" : p.recent ? "Recent" : (trail().at(-1)?.name ?? title()));
  const listed = () => (glance() ? peeked() : !hold() && chosen().length > 1 ? chosen() : entries());
  const listName = () => (glance() ? glance()!.name : !hold() && chosen().length > 1 ? "Selection" : place1());
  const about = () => one() ?? (chosen().length || far() ? null : openDir());
  const acted = () => (chosen().length ? chosen() : about() ? [about()!] : []);

  const Upper = () => (
    <>
      <Show when={file()?.id} fallback={
        <div class="stage">
          <header class="top">
            <b class="cut">{listName()}</b>
            <span class="pos">{hold() && chosen().length ? `${chosen().length} of ` : ""}{ready() ? plural(listed().length, "item") : ""}</span>
            <Show when={coarse() && !glance() && entries().length}>
              <button class="btn" onClick={() => (picking() ? (setPicking(false), setSelected(new Set<string>()), setHold(false)) : (setPicking(true), setHold(true)))}>{picking() ? "Done" : "Select"}</button>
            </Show>
            <Show when={listed().length}><Picker grid={tiled()} onPick={pickView} /></Show>
          </header>
          <Show when={ready() && !folderError()}>
            <Show when={listed().length} fallback={<Show when={!glance()} fallback={<State><p>{glanced() ? "This folder is empty." : ""}</p></State>}><Show when={!above(layout())} fallback={<State><p>The first files are on their way.</p></State>}><Blank /></Show></Show>}>
              <Spread items={listed()} label="Files in the preview" grid={tiled()} far={far() && !glance()} place={`${spot()} ${glance()?.id ?? ""} ${query()}`}
                attrs={(e, i) => (glance() ? { "aria-label": label(e), "aria-selected": false, "aria-posinset": i + 1, ...beside(e) } : item(e, i, true))}
                classes={(e) => ({ target: dropping()?.id === e.id })}
                onOpen={(e) => (glance() ? beside(e).onClick() : e.kind === "folder" ? enter(e.id) : select(e.id))}
                onToggle={(e) => !glance() && (flip(e.id), setHold(true), setFocus(entries().findIndex((x) => x.id === e.id)))}
                onKey={(x) => shared(x) && x.preventDefault()} />
            </Show>
          </Show>
        </div>
      }>
        {(id) => (
          <Show when={!viewing()} fallback={<div class="stage" />}>
            <FileStage list={files()} at={id()} big={big()} onBig={setBig} onGo={select} onView={() => view(id())}
              before={<Show when={narrow()}><IconButton icon="left" label="Close the preview" onClick={() => setCover(false)} /></Show>}
              field={narrow() && namingId() === id() ? <Field entry={one()!} /> : undefined} />
          </Show>
        )}
      </Show>
      <Details entry={about()} many={chosen().length > 1 ? chosen() : []} name={place1()} place={p.recent} holds={ready() ? listed().length : undefined}
        search={results() && !chosen().length ? <Found /> : undefined} actions={acted().length || far() ? choices(acted(), false) : ofVault()} onAct={(a) => act(a, acted())} />
    </>
  );
  /** The heading of the open folder on a narrow window. */
  const FolderBar = () => (
    <Show when={!picking()} fallback={
      <div class="bar picking" role="group" aria-label="Selection">
        <b class="grow" role="status">{plural(chosen().length, "item")} selected</b>
        <Menu label="Actions for the selection" items={choices().filter((c) => c.id !== "open")} onSelect={(a) => act(a)} trigger={(t) => (
          <button {...t} class="btn" disabled={!chosen().length}>Actions</button>
        )} />
        <button class="btn" onClick={() => (setPicking(false), setSelected(new Set<string>()))}>Done</button>
      </div>
    }>
      <div class="bar folder-bar">
        <div class="what">
          <Show when={namingId() && namingId() === openDir()?.id} fallback={<b class="cut">{place1()}</b>}><Field entry={openDir()!} /></Show>
          <span>{ready() ? plural(entries().length, "item") : ""}</span>
        </div>
        <Show when={entries().length}><button class="btn" onClick={() => setPicking(true)}>Select</button></Show>
        <Show when={!far() && (openDir() || ofVault().length)}>
          <Menu label="Actions for this folder" items={openDir() ? choices([openDir()!]) : ofVault()} onSelect={(a) => act(a, openDir() ? [openDir()!] : [])} trigger={(t) => (
            <button {...t} class="btn icon" aria-label="Actions for this folder"><Icon name="more" /></button>
          )} />
        </Show>
        <Show when={entries().length}><Picker grid={tiled()} onPick={pickView} /></Show>
      </div>
      <Show when={results()}><div class="bar"><Found /></div></Show>
    </Show>
  );

  return (
    <div
      class="files"
      onDragOver={(e) => over(e)}
      onDragLeave={(e) => !e.currentTarget.contains(e.relatedTarget as Node | null) && setDropping(null)}
      onDragEnd={() => setDropping(null)}
      // The row that a drag began on may be gone, and then nothing ends it.
      onPointerMove={() => dropping() && setDropping(null)}
      onDrop={(e) => drop(e)}
    >
      <h1 class="sr">{p.recent ? "Recent" : (path().at(-1)?.name ?? title())}</h1>
      <div class="bar tools">
        <Show when={SHARED} fallback={<span class="app">Drive</span>}><Back /></Show>
        <Show when={!results()} fallback={<div class="crumbs"><b class="cut">Results for “{query().trim()}”</b></div>}>
          <Show when={!p.recent} fallback={<div class="crumbs"><b>Recent</b></div>}><Way /></Show>
        </Show>
        <div class="find">
          <Icon name="search" />
          <input ref={search} class="input search" type="search" placeholder="Search" aria-label="Search names and content in this vault" value={query()} onInput={(e) => (setQuery(e.currentTarget.value), !e.currentTarget.value && endedSearch())}
            onKeyDown={(e) => {
              if (e.key === "Escape") (endSearch(), takeFocus());
              if (e.key === "ArrowDown" || e.key === "Enter") (e.preventDefault(), takeFocus());
            }} />
          <Show when={query()} fallback={<kbd aria-hidden="true">/</kbd>}><IconButton icon="close" label="Clear search" onClick={() => (endSearch(), search.focus())} /></Show>
        </div>
        <button class="btn" aria-label="New folder" disabled={!writable() || p.recent} title={p.recent ? "Open a folder first" : undefined} onClick={newHere}>
          <Icon name="newfolder" />
          <span class="label-wide">New folder</span>
        </button>
        <Menu
          label="Upload"
          items={[{ id: "files", label: "Files", icon: "file" }, { id: "folder", label: "A folder", icon: "folder" }, ...(fetches.able ? [{ id: "link", label: "From a link", icon: "link", rule: true }] : [])]}
          onSelect={(id) => (id === "link" ? setLinking(folderId()) : (id === "files" ? pick : pickFolder).click())}
          trigger={(t) => (
            <button {...t} class="btn" classList={{ primary: !bare() }} aria-label="Upload" disabled={!writable() || p.recent} title={p.recent ? "Open a folder first" : writable() ? undefined : offline() ? "The service is unreachable" : "This device may not add files"}>
              <Icon name="upload" />
              <span class="label-wide">Upload</span>
            </button>
          )}
        />
        <input ref={pick} type="file" multiple hidden onChange={(e) => (fromInput(e.currentTarget.files), (e.currentTarget.value = ""))} />
        <input ref={pickFolder} type="file" hidden {...{ webkitdirectory: true }} onChange={(e) => (fromInput(e.currentTarget.files), (e.currentTarget.value = ""))} />
      </div>
      <Show when={linking()}><FromLink folder={linking()} onClose={() => setLinking("")} /></Show>
      <Show when={unzipping()}>{(e) => <FromLink folder={e().parent ?? folderId()} zip={{ id: e().id, name: e().name }} onClose={() => setUnzipping(undefined)} />}</Show>
      <Halves cover={cover() && !!file()} taps={picking()} upper={<Upper />} bar={<FolderBar />}>
        <Show when={!narrow()}>
          <For each={above1().map((d) => d.id)}>
            {(id, i) => {
              const dir = () => trail().find((d) => d.id === id) ?? { id, name: "" };
              return (
                <Column id={id} name={dir().name} way={trail()[i() + 1]?.id} order={sort()} attrs={beside} classes={(e) => ({ target: dropping()?.id === e.id, asked: context()?.of?.[0].id === e.id })}
                  naming={namingId()} field={(e) => <><Icon name={kindOf(e)} /><Field entry={e} /></>} target={dropping()?.id === id}
                  onDragOver={(e) => over(e, dir())} onDrop={(e) => dropping()?.id === id && drop(e, id)} />
              );
            }}
          </For>
        </Show>
        <div
          ref={content}
          class="content"
          classList={{ far: far(), finger: coarse() && !picking(), target: dropping()?.id === folderId() && dropping()!.moves }}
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
          onClick={(e) => (e.target === content || e.target === list) && !picking() && (setSelected(new Set<string>()), setHold(false))}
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
              <div class="head cols">
                <Header by="name" label="Name" />
                <Show when={far()}><span class="folder">Folder</span><span class="ago">{p.recent && !results() ? "Arrived" : "Modified"}</span></Show>
                <span class="marks">Evidence</span>
                <Header by="size" label="Size" class="right size" />
                <Show when={!far()}><Header by="time" label="Modified" class="right when" /></Show>
              </div>
              <Show when={!p.recent && !found()}><UploadingHere /></Show>
              <Show when={naming() === "folder"}>
                <div class="rename in-flow" style={{ height: `${row()}px` }}>
                  <Icon name="folder" />
                  <NameField value="" check={(n) => free(folderId(), n)} onSave={(n) => void attempt(() => newFolder(n))} onEnd={named} />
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
                <Show when={!above(layout())}><Show when={narrow()} fallback={<p class="none">{found() ? "Nothing to show" : "Nothing in here"}</p>}><Blank /></Show></Show>
              }>
                <div class="rows" style={{ height: grid() ? `${Math.ceil(entries().length / across()) * lineH() - tiles().gap + 2 * tiles().edge}px` : `${entries().length * row()}px`, opacity: searching() && query() ? 0.6 : 1 }}>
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
                        const classes = () => ({
                          focus: focus() === s.index, saving: s.entry.saving, target: dropping()?.id === s.entry.id, asked: context()?.of?.[0].id === id,
                          odd: s.index % 2 === 0, joins: s.index > 0 && selected().has(id) && selected().has(entries()[s.index - 1]?.id),
                        });
                        const spotOf = () => (grid()
                          ? { width: `${tiles().w}px`, height: `${tiles().h}px`, transform: `translate(${tiles().edge + (s.index % across()) * (tiles().w + tiles().gap)}px, ${tiles().edge + Math.floor(s.index / across()) * lineH()}px)` }
                          : { top: `${s.index * row()}px`, height: `${row()}px` });
                        return (
                          <div {...common(s.entry, s.index)} class={grid() ? "tile" : "item cols"} classList={classes()} style={spotOf()}>
                            <Show when={!grid()} fallback={<TileFace entry={s.entry} under={underOf(s.entry, far())} />}><Cells entry={s.entry} far={far()} /></Show>
                          </div>
                        );
                      }}
                    </For>
                  </div>
                  {/* Beside the list, which may hold nothing but its options. */}
                  <Show when={namingId() && !(narrow() && cover()) ? live().get(namingId()!) : undefined}>
                    {(s) => (
                      <div class="rename" style={grid()
                        ? { left: `${tiles().edge + (s().index % across()) * (tiles().w + tiles().gap)}px`, right: "auto", width: `${tiles().w}px`, height: `${row()}px`, top: `${tiles().edge + Math.floor(s().index / across()) * lineH() + tiles().h - row()}px` }
                        : { top: `${s().index * row()}px`, height: `${row()}px` }}>
                        <Icon name={kindOf(s().entry)} />
                        <Field entry={naming() as Entry} />
                      </div>
                    )}
                  </Show>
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
        <Show when={dropping()}>
          {(to) => <div class="drop-hint"><span class="cut">{to().moves ? "Move" : "Drop to upload"} into {to().name}</span></div>}
        </Show>
      </Halves>
      <Show when={context()} keyed>
        {(at) => <Menu label="Actions" at={at} items={choices(at.of ?? chosen())} onSelect={(a) => (a === "pick" && at.of && setSelected(new Set(at.of.map((e) => e.id))), act(a, at.of ?? chosen()))} onClose={() => (setContext(null), setTimeout(() => document.activeElement === document.body && !naming() && takeFocus()))} />}
      </Show>
      <Show when={moving()} keyed>
        {(l) => <FolderPicker title={`Move ${l.length === 1 ? l[0].name : plural(l.length, "item")} to`} button="Move here" exclude={l.map((e) => e.id)} here={l.every((e) => own(e) === own(l[0])) ? own(l[0]) : undefined}
          onClose={() => (setMoving(null), takeFocus())} onPick={(to) => (setMoving(null), void move(l, to))} />}
      </Show>
      <Show when={leavingTo()} keyed>{(ids) => <ToVault ids={ids} onClose={() => (setLeavingTo(null), takeFocus())} />}</Show>
      <Show when={viewing()}>
        <Viewer list={files()} at={viewing()!} big={big()} onBig={setBig} onGo={view} onClose={endView} />
      </Show>
      <Show when={versions()} keyed>{(e) => <Versions entry={e} onClose={() => setVersions(null)} />}</Show>
    </div>
  );
}
