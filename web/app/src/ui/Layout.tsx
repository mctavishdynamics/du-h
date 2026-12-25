// The pieces of every place that lists files: the two halves with their
// divider, tiles or rows in the upper one, columns in the lower one, and the
// field that takes a name where the item stands.

import { createEffect, createMemo, createResource, createSignal, For, on, onCleanup, onMount, Show, type JSX, type ParentProps } from "solid-js";
import { Portal } from "solid-js/web";
import type { Entry } from "../core/types";
import { Picture } from "./Picture";
import { evidence, Icon, kindOf, Name, narrow, pixel, Problems, rowHeight, Strip } from "./parts";
import { edited, epoch, facts, key, known, look, places, searchFrom, vault, wantFacts } from "./store";
import { SHARED } from "../core/place";
import { Back } from "./Shares";
import { ago, plain, size, time } from "./format";

export interface Sort { by: "name" | "size" | "time"; down: boolean }
const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
export const byName = (a: { name: string }, b: { name: string }) => collator.compare(a.name, b.name);
export function inOrder(list: Entry[], { by, down }: Sort): Entry[] {
  const value = (e: Entry) => (by === "size" ? facts[key(e)]?.size : facts[key(e)]?.mtimeMs) ?? -1;
  return [...list].sort((a, b) => {
    if (a.kind !== b.kind) return a.kind === "folder" ? -1 : 1;
    const o = by === "name" ? byName(a, b) : value(a) - value(b);
    return down ? -o : o;
  });
}

/** The pixel of the theme, as it is now. */
export function usePixel() {
  const [px, setPx] = createSignal(pixel());
  const look = () => setPx(pixel());
  addEventListener("resize", look);
  createEffect(() => (narrow(), look()));
  onCleanup(() => removeEventListener("resize", look));
  return [px, look] as const;
}

// -- the halves ---------------------------------------------------------------------------

/** The upper half with preview and details, and the columns below it. On a
 *  narrow window the upper one covers the columns while something is open. */
export function Halves(p: ParentProps<{ upper: JSX.Element; bar?: JSX.Element; cover: boolean; taps?: boolean }>) {
  let box!: HTMLDivElement;
  let columns!: HTMLDivElement;
  const [split, setSplit] = createSignal(Number(localStorage.getItem("columns-height")) || 0);
  const [now, setNow] = createSignal(0);
  onMount(() => {
    const o = new ResizeObserver(() => setNow(Math.round(columns.offsetHeight)));
    o.observe(columns);
    onCleanup(() => o.disconnect());
  });
  const most = () => Math.max(120, Math.floor(box.clientHeight / pixel()) - 178);
  const to = (height: number) => {
    const n = Math.round(Math.max(120, Math.min(most(), height / pixel())));
    setSplit(n);
    localStorage.setItem("columns-height", String(n));
  };
  const drag = (e: PointerEvent) => {
    e.preventDefault();
    const line = e.currentTarget as HTMLElement;
    line.setPointerCapture(e.pointerId);
    const from = e.clientY + columns.offsetHeight;
    const move = (x: PointerEvent) => to(from - x.clientY);
    const end = () => (line.removeEventListener("pointermove", move), line.removeEventListener("pointerup", end), line.removeEventListener("pointercancel", end));
    line.addEventListener("pointermove", move);
    line.addEventListener("pointerup", end);
    line.addEventListener("pointercancel", end);
  };
  return (
    <div class="halves" classList={{ taps: p.taps }} ref={box} style={split() ? { "--split": `calc(${split()} * var(--u))` } : {}}>
      <Show when={!narrow() || p.cover}><section class="panel" aria-label="Preview">{p.upper}</section></Show>
      <Show when={!narrow()} fallback={p.bar}>
        <div class="split" role="separator" aria-orientation="horizontal" aria-label="Height of the columns" tabindex="0"
          aria-valuemin={120} aria-valuemax={Math.max(120, now(), 2000)} aria-valuenow={now()} aria-valuetext={`${now()} pixels`}
          onPointerDown={drag}
          onKeyDown={(e) => {
            const d = { ArrowUp: 1, ArrowDown: -1 }[e.key];
            if (d) (e.preventDefault(), to(columns.offsetHeight + d * 24 * pixel()));
          }} />
      </Show>
      <div class="columns" ref={columns} inert={narrow() && p.cover}>{p.children}</div>
    </div>
  );
}

// -- what a row says ------------------------------------------------------------------------

/** The folder that holds a match, and when the file came. */
export const whereOf = (e: Entry) => {
  const above = (e.path ?? "").slice(0, -e.name.length - 1).split("/").filter(Boolean);
  return above.at(-1) ?? "Top of the vault";
};
export const whenOf = (e: Entry) => (e.at ? `${ago(e.at * 1000)}${e.device ? ` from ${e.device}` : ""}` : time(facts[key(e)]?.mtimeMs));

/** The cells of a file in a list. `far` adds the folder that holds it. */
export function Cells(p: { entry: Entry; far?: boolean }) {
  const e = () => p.entry;
  const f = () => facts[key(e())];
  return (
    <>
      <div class="name">
        <Icon name={kindOf(e())} />
        <Show when={p.far && narrow()} fallback={<Name text={e().name} />}>
          <span class="two"><Name text={e().name} /><span class="cut where">{whereOf(e())}, {whenOf(e())}</span></span>
        </Show>
        <Show when={e().within}><span class="small dim">in its {e().within}</span></Show>
        <Show when={e().similar}><span class="mark similar" title="Another name here differs only in case or accents">similar names</span></Show>
        <Show when={e().conflict && e().kind === "file"}><span class="mark conflict" title="Another device changed the same file. Compare the two, then rename or delete this one">conflict</span></Show>
        <Show when={e().saving}><span class="small dim">Saving</span></Show>
      </div>
      <Show when={p.far}>
        <span class="cut dim folder" title={e().path}>{whereOf(e())}</span>
        <span class="cut dim ago" title={whenOf(e())}>{whenOf(e())}</span>
      </Show>
      <span class="marks"><Show when={e().kind === "file"}><Strip flags={evidence(e())} /></Show></span>
      <span class="right dim size">{e().kind === "file" ? (f()?.error ? "unreadable" : size(f()?.size)) : ""}</span>
      <Show when={!p.far}><span class="right dim when">{time(f()?.mtimeMs)}</span></Show>
    </>
  );
}

/** The inside of a tile. */
export function TileFace(p: { entry: Entry; under?: JSX.Element }) {
  return (
    <>
      <div class="pic"><Picture entry={p.entry} role="thumbnail" /></div>
      <div class="name"><Name text={p.entry.name} /></div>
      <div class="under">{p.under}</div>
    </>
  );
}
export const underOf = (e: Entry, far?: boolean) => (
  <>
    <Show when={e.kind === "file"} fallback={<span class="cut">{far ? whereOf(e) : "Folder"}</span>}>
      <Strip flags={evidence(e)} />
      <Show when={far}><span class="cut">{whereOf(e)}, {whenOf(e)}</span></Show>
    </Show>
    <Show when={e.conflict}><span class="mark conflict">conflict</span></Show>
  </>
);
/** Tiles share the width evenly. */
export function tiling(width: number, px: number) {
  const [gap, edge] = [8 * px, 12 * px];
  const n = Math.max(1, Math.floor((width - 2 * edge + gap) / ((narrow() ? 150 : 176) * px + gap)));
  return { n, w: (width - 2 * edge - (n - 1) * gap) / n, h: 152 * px, gap, edge };
}

// -- tiles or rows in the upper half -----------------------------------------------------------

export function Spread(p: {
  items: Entry[];
  label: string;
  grid: boolean;
  far?: boolean;
  /** Another place begins at its top. */
  place: string;
  attrs: (e: Entry, i: number) => JSX.HTMLAttributes<HTMLDivElement>;
  classes?: (e: Entry) => Record<string, boolean | undefined>;
  under?: (e: Entry) => JSX.Element;
  cells?: (e: Entry) => JSX.Element;
  onOpen: (e: Entry) => void;
  /** Space selects without leaving the tiles. */
  onToggle?: (e: Entry, i: number) => void;
  onKey?: (x: KeyboardEvent) => void;
  /** The arrow keys select as they go. */
  keys?: (e: Entry, i: number, more: boolean) => void;
  /** Tells the rows of two lists apart. */
  id?: string;
}) {
  let root!: HTMLDivElement;
  const [box, setBox] = createSignal({ w: 600, h: 400 });
  const [top, setTop] = createSignal(0);
  const [at, setAt] = createSignal(0);
  const [px, measure] = usePixel();
  onMount(() => {
    const o = new ResizeObserver(() => (measure(), setBox({ w: root.clientWidth, h: root.clientHeight })));
    o.observe(root);
    onCleanup(() => o.disconnect());
  });
  createEffect(on(() => p.place, () => (setAt(0), root?.scrollTo(0, 0)), { defer: true }));
  const t = () => tiling(box().w, px());
  const row = () => rowHeight(px());
  const across = () => (p.grid ? t().n : 1);
  const line = () => (p.grid ? t().h + t().gap : row());
  const lead = () => (p.grid ? t().edge : 0);
  const focus = () => Math.min(at(), Math.max(0, p.items.length - 1));
  const shown = createMemo(() => {
    const over = p.grid ? 2 : 8;
    const first = Math.max(0, Math.floor(top() / line()) - over) * across();
    const out = p.items.slice(first, first + (Math.ceil(box().h / line()) + 2 * over) * across()).map((entry, i) => ({ entry, index: first + i }));
    const f = focus();
    if (p.items[f] && !out.some((s) => s.index === f)) out.push({ entry: p.items[f], index: f });
    return out;
  });
  createEffect(() => wantFacts(shown().map((s) => s.entry)));
  const live = createMemo(() => new Map(shown().map((s) => [s.entry.id, s])));
  const ids = createMemo(() => shown().map((s) => s.entry.id));
  const reveal = (i: number) => {
    const y = Math.floor(i / across()) * line() + lead();
    if (y - lead() < root.scrollTop) root.scrollTop = y - lead();
    else if (y + line() > root.scrollTop + root.clientHeight) root.scrollTop = y + line() - root.clientHeight;
  };
  const keydown = (x: KeyboardEvent) => {
    if (x.target !== root) return;
    const n = p.items.length;
    const page = Math.max(1, Math.floor(box().h / line())) * across();
    const step = ({ ArrowUp: -across(), ArrowDown: across(), ...(p.grid ? { ArrowLeft: -1, ArrowRight: 1 } : {}), PageUp: -page, PageDown: page, Home: -n, End: n } as Record<string, number>)[x.key];
    const e = p.items[focus()];
    if (step && n) {
      const to = focus() + step;
      // Below the last line there is nothing to go to.
      if (!["ArrowUp", "ArrowDown"].includes(x.key) || (to >= 0 && to < n)) setAt(Math.max(0, Math.min(n - 1, to)));
      reveal(focus());
      if (!x.ctrlKey && !x.metaKey) p.keys?.(p.items[focus()], focus(), x.shiftKey);
    } else if (x.key === "Enter" && e) p.onOpen(e);
    else if (x.key === " " && e) (p.onToggle ?? p.onOpen)(e, focus() as never);
    else return p.onKey?.(x);
    x.preventDefault();
  };
  return (
    <div ref={root} class="spread" role="listbox" aria-multiselectable="true" aria-label={p.label} tabindex="0"
      aria-activedescendant={p.items.length ? `${p.id ?? "tile"}-${focus()}` : undefined} onScroll={() => setTop(root.scrollTop)} onKeyDown={keydown}>
      <div role="presentation" style={{ height: `${p.grid ? Math.ceil(p.items.length / across()) * line() - t().gap + 2 * t().edge : p.items.length * line()}px` }} />
      <For each={ids()}>
        {(id) => {
          const s = createMemo((last: { entry: Entry; index: number }) => live().get(id) ?? last, live().get(id)!);
          const a = () => p.attrs(s().entry, s().index);
          return (
            <div {...a()} id={`${p.id ?? "tile"}-${s().index}`} role="option"
              class={p.grid ? "tile" : `item cols ${s().index % 2 ? "" : "odd"}`}
              classList={{ focus: focus() === s().index, saving: s().entry.saving, ...p.classes?.(s().entry) }}
              onPointerDown={() => setAt(s().index)}
              style={p.grid
                ? { width: `${t().w}px`, height: `${t().h}px`, transform: `translate(${t().edge + (s().index % across()) * (t().w + t().gap)}px, ${t().edge + Math.floor(s().index / across()) * line()}px)` }
                : { top: `${s().index * row()}px`, height: `${row()}px` }}>
              <Show when={p.grid} fallback={p.cells ? p.cells(s().entry) : <Cells entry={s().entry} far={p.far} />}>
                <TileFace entry={s().entry} under={p.under ? p.under(s().entry) : underOf(s().entry, p.far)} />
              </Show>
            </div>
          );
        }}
      </For>
    </div>
  );
}

// -- a folder on the way to the open one ----------------------------------------------------------

export function Column(p: {
  id: string;
  name: string;
  /** The folder in it that is open, or leads there. */
  way?: string;
  order: Sort;
  attrs: (e: Entry) => JSX.HTMLAttributes<HTMLDivElement>;
  classes: (e: Entry) => Record<string, boolean | undefined>;
  /** What stands in the place of a row while its name is changed. */
  field: (e: Entry) => JSX.Element;
  naming?: string;
  target?: boolean;
  onDragOver?: (x: DragEvent) => void;
  onDrop?: (x: DragEvent) => void;
}) {
  let root!: HTMLDivElement;
  const [px, measure] = usePixel();
  const [top, setTop] = createSignal(0);
  const [tall, setTall] = createSignal(400);
  const [read] = createResource(() => [p.id, epoch()] as const, async ([id]) => (vault() ? (await look(id))?.entries : undefined));
  const rows = createMemo(() => inOrder(edited(read.latest ?? known(p.id)?.entries ?? [], p.id), p.order));
  const row = () => rowHeight(px());
  onMount(() => {
    const o = new ResizeObserver(() => (measure(), setTall(root.clientHeight)));
    o.observe(root);
    onCleanup(() => o.disconnect());
    root.scrollTop = places.get(p.id)?.top ?? 0;
  });
  // The folder on the way is in sight.
  let shownWay = "";
  createEffect(() => {
    const i = rows().findIndex((e) => e.id === p.way);
    if (i < 0 || shownWay === p.way) return;
    shownWay = p.way!;
    requestAnimationFrame(() => {
      const y = i * row();
      if (y < root.scrollTop || y + 2 * row() > root.scrollTop + root.clientHeight) root.scrollTop = y - root.clientHeight / 2;
    });
  });
  const shown = createMemo(() => {
    const first = Math.max(0, Math.floor(top() / row()) - 8);
    return rows().slice(first, first + Math.ceil(tall() / row()) + 16).map((entry, i) => ({ entry, index: first + i }));
  });
  const live = createMemo(() => new Map(shown().map((s) => [s.entry.id, s])));
  const ids = createMemo(() => shown().map((s) => s.entry.id));
  return (
    <div class="column" classList={{ target: p.target }} ref={root} tabindex="-1" onDragOver={p.onDragOver} onDrop={p.onDrop}
      onScroll={() => (setTop(root.scrollTop), places.set(p.id, { top: root.scrollTop, item: p.way }))}>
      <div class="title-row"><b class="cut" title={p.name}>{p.name}</b><span>{rows().length || ""}</span></div>
      <div class="rows" role="listbox" aria-label={`Folder on the way: ${p.name}`} style={{ height: `${rows().length * row()}px` }}>
        <For each={ids()}>
          {(id) => {
            const s = createMemo((last: { entry: Entry; index: number }) => live().get(id) ?? last, live().get(id)!);
            const e = () => ({ ...s().entry, parent: p.id });
            return (
              <Show when={p.naming !== id} fallback={<div class="rename" style={{ top: `${s().index * row()}px`, height: `${row()}px` }}>{p.field(e())}</div>}>
                <div {...p.attrs(e())} role="option" aria-selected="false" aria-current={p.way === id ? "true" : undefined} aria-label={`${s().entry.kind === "folder" ? "Folder " : ""}${s().entry.name}`}
                  class={`item way-row ${s().index % 2 ? "" : "odd"}`} classList={{ way: p.way === id, saving: s().entry.saving, ...p.classes(s().entry) }}
                  style={{ top: `${s().index * row()}px`, height: `${row()}px` }}>
                  <div class="name"><Icon name={kindOf(s().entry)} /><Name text={s().entry.name} /></div>
                  <Show when={s().entry.kind === "folder"} fallback={<Problems flags={evidence(s().entry)} />}><Icon name="right" class="go" /></Show>
                </div>
              </Show>
            );
          }}
        </For>
      </div>
    </div>
  );
}

// -- a name, typed where the item stands -------------------------------------------------------------

/** Enter keeps the name, Escape leaves everything as it was, and going
 *  elsewhere keeps a name that is good. `check` says what is wrong. */
export function NameField(p: { value: string; file?: boolean; check: (name: string) => Promise<void>; onSave: (name: string) => void; onEnd: () => void }) {
  let input!: HTMLInputElement;
  const [error, setError] = createSignal("");
  const [spot, setSpot] = createSignal({ x: 0, y: 0 });
  let over = false;
  let turn = 0;
  let timer = 0;
  const end = p.value.lastIndexOf(".");
  const ending = p.file && end > 0 ? p.value.slice(end) : "";
  /** A name without its extension keeps the one that it had. */
  const name = () => {
    const n = input.value.trim();
    return n && ending && !n.includes(".") ? n + ending : n;
  };
  onMount(() => {
    const go = () => {
      input.focus({ preventScroll: true });
      input.setSelectionRange(0, end > 0 && p.file ? end : p.value.length);
    };
    go();
    requestAnimationFrame(() => document.activeElement !== input && go());
  });
  onCleanup(() => clearTimeout(timer));
  const wrong = async () => {
    const mine = ++turn;
    const n = name();
    if (!n || n === p.value) return "";
    const e = await p.check(n).then(() => "", plain);
    if (mine === turn && !over) {
      const r = input.getBoundingClientRect();
      setSpot({ x: r.left, y: r.bottom + 4 });
      setError(e);
    }
    return e;
  };
  const finish = () => {
    over = true;
    setError("");
    p.onEnd();
  };
  const keep = async (away: boolean) => {
    if (over) return;
    const n = name();
    if (!n || n === p.value) return n || away || p.value ? finish() : undefined;
    clearTimeout(timer);
    const e = await wrong();
    if (over || (e && !away)) return;
    if (!e) p.onSave(n);
    finish();
  };
  return (
    <>
      <input ref={input} class="name-field" aria-label="Name" value={p.value} autocomplete="off" spellcheck={false} aria-invalid={!!error()}
        aria-describedby={error() ? "name-problem" : undefined} enterkeyhint="done"
        onInput={() => (clearTimeout(timer), setError(""), (timer = window.setTimeout(() => void wrong(), 120)))}
        onKeyDown={(e) => {
          e.stopPropagation();
          if (e.isComposing) return;
          if (e.key === "Enter") (e.preventDefault(), void keep(false));
          else if (e.key === "Escape") (e.preventDefault(), finish());
        }}
        onClick={(e) => e.stopPropagation()}
        // Another window took the keyboard: the field waits.
        onBlur={() => document.hasFocus() && void keep(true)} />
      <Show when={error()}>
        <Portal><div id="name-problem" class="bad-name" role="alert" style={{ left: `${spot().x}px`, top: `${spot().y}px` }}>{error()}</div></Portal>
      </Show>
    </>
  );
}

/** The first thing in the bar: the name of the app, or the way back from a
 *  shared folder. */
export const TopName = () => <Show when={SHARED} fallback={<span class="app">Drive</span>}><Back /></Show>;

/** The search field of a place that has no files of its own to search. */
export function SearchElsewhere() {
  return (
    <div class="find">
      <Icon name="search" />
      <input class="input search" type="search" placeholder="Search" aria-label="Search names and content in this vault"
        onInput={(e) => {
          searchFrom(e.currentTarget.value);
          queueMicrotask(() => {
            const to = document.querySelector<HTMLInputElement>(".tools .search");
            to?.focus();
            to?.setSelectionRange(to.value.length, to.value.length);
          });
        }} />
    </div>
  );
}
