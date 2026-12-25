// The trash, laid out as the files: one column, the preview above it, and
// the details with what can be done.

import { createEffect, createMemo, createResource, createSignal, For, on, onCleanup, Show } from "solid-js";
import type { Entry } from "../core/types";
import { FolderPicker } from "./FolderPicker";
import { byName, Halves, SearchElsewhere, Spread, TopName } from "./Layout";
import { coarse, Dialog, Icon, IconButton, kindOf, kindWord, Loaded, Menu, Name, narrow, Part, Picker, State, type Choice as Item } from "./parts";
import { Picture } from "./Picture";
import { attempt, change, core, coverage, epoch, offline, say, vault } from "./store";
import { plural, size, time, when } from "./format";

interface Trashed { id: string; name: string; kind: "folder" | "file"; from: string; at: number; daysLeft: number; trashed: number; size: number; version: string | null; media: string | null }

const from = (t: Trashed) => (t.from === "/" ? "the top of the vault" : t.from);
const last = (t: Trashed) => (t.daysLeft ? `${plural(t.daysLeft, "day")} left` : "goes with the next cleanup");
const entry = (t: Trashed): Entry => ({ id: t.id, name: t.name, kind: t.kind, version: t.version, media: t.media, revision: 0, versions: 1, similar: false, conflict: false });

export function Trash() {
  const [read, { refetch }] = createResource(epoch, () => core.call("trashList") as Promise<{ items: Trashed[]; size: number }>);
  const items = () => read.latest?.items ?? [];
  const [picked, setPicked] = createSignal<Set<string>>(new Set<string>());
  const chosen = createMemo(() => items().filter((t) => picked().has(t.id)));
  /** What the question is about: some items, or the whole trash. */
  const [purge, setPurge] = createSignal<{ list: Trashed[]; all?: boolean; size: number } | null>(null);
  const [busy, setBusy] = createSignal(false);
  const copies = () => coverage()?.targets.filter((t) => t.role !== "primary").length ?? 0;
  const what = (l: Trashed[]) => (l.length === 1 ? l[0].name : plural(l.length, "item"));
  /** A restore that waits for an answer: a folder is gone, or a name is taken. */
  interface Choice { list: Trashed[]; gone: boolean; params: { folder?: string; onlyGone?: boolean; keepBoth?: boolean } }
  const [choice, setChoice] = createSignal<Choice | null>(null);
  const [placing, setPlacing] = createSignal<Choice | null>(null);
  const restore = (l: Trashed[], params: Choice["params"] = {}) =>
    attempt(async () => {
      setBusy(true);
      try {
        await change("untrashItem", { ids: l.map((t) => t.id), ...params });
      } catch (e) {
        const m = (e as Error).message ?? "";
        const gone = /^folder gone:/.test(m);
        if (!gone && (params.keepBoth || !/name collision|sibling named/i.test(m))) throw e;
        return void setChoice({ list: l, gone, params });
      } finally {
        setBusy(false);
      }
      setChoice(null);
      setPicked(new Set<string>());
      const homes = [...new Set(l.map((t) => t.from))];
      say(`${what(l)} ${l.length === 1 ? "is" : "are"} back${params.folder || homes.length > 1 ? "" : ` in ${from(l[0])}`}.`);
    });
  /** Into another folder goes only what has none of its own any more. */
  const place = (c: Choice, folder: string) => {
    setPlacing(null);
    setChoice(null);
    void restore(c.list, { ...c.params, folder, onlyGone: true });
  };
  type By = "name" | "from" | "at" | "size";
  const [order, setOrder] = createSignal<{ by: By; down: boolean }>({ by: "at", down: true });
  const list = createMemo(() => {
    const { by, down } = order();
    // As it comes: the last one first, and what went together by name.
    if (by === "at" && down) return items();
    const l = [...items()].sort((a, b) => (by === "name" ? byName(a, b) : by === "from" ? a.from.localeCompare(b.from) : a[by] - b[by]) || byName(a, b));
    return down ? l.reverse() : l;
  });
  const rows = createMemo(() => list().map(entry));
  const of = createMemo(() => new Map(items().map((t) => [t.id, t])));
  const one = () => (chosen().length === 1 ? chosen()[0] : null);
  const [tiled, setTiled] = createSignal(localStorage.getItem("view") !== "list");
  const [picking, setPicking] = createSignal(false);
  /** The items stay above while some of them are selected there. */
  const [hold, setHold] = createSignal(false);
  const [cover, setCover] = createSignal(false);
  const [menu, setMenu] = createSignal<{ x: number; y: number } | null>(null);
  let anchor = 0;
  const free = () => !!vault()?.contribute && !offline() && !busy();
  const wipe = (l: Trashed[], all = false) => setPurge({ list: l, all, size: all ? read.latest!.size : l.reduce((n, t) => n + t.size, 0) });
  const what1 = (): Item[] => [
    ...(vault()?.contribute ? [{ id: "back", label: "Put back", icon: "left" }] : []),
    ...(vault()?.owner ? [{ id: "wipe", label: "Delete forever", icon: "trash", danger: true, rule: !!vault()?.contribute, key: "Del" }] : []),
  ];
  const act = (id: string) => (id === "back" ? void restore(chosen()) : wipe(chosen()));
  const click = (x: MouseEvent, i: number, tile: boolean) => {
    const id = list()[i].id;
    const several = x.shiftKey || x.ctrlKey || x.metaKey || picking();
    if (x.shiftKey) setPicked(new Set(list().slice(Math.min(anchor, i), Math.max(anchor, i) + 1).map((t) => t.id)));
    else if (several) toggle(id);
    else (setPicked(new Set([id])), narrow() && setCover(true));
    if (!x.shiftKey) anchor = i;
    setHold(several && (tile || picking()));
  };
  const toggle = (id: string) => setPicked((s) => {
    const n = new Set(s);
    if (!n.delete(id)) n.add(id);
    return n;
  });
  /** The arrow keys go through the column and select, as in the files. */
  const setPicked1 = (e: Entry, i: number, more: boolean) => {
    setHold(false);
    if (more) return void setPicked(new Set(list().slice(Math.min(anchor, i), Math.max(anchor, i) + 1).map((t) => t.id)));
    anchor = i;
    setPicked(new Set([e.id]));
  };
  const attrs = (tile: boolean) => (e: Entry, i: number) => {
    const t = of().get(e.id)!;
    return {
      "aria-selected": picked().has(e.id), "aria-posinset": i + 1, "aria-setsize": list().length,
      "aria-label": `${e.kind === "folder" ? "Folder " : ""}${e.name}, was in ${from(t)}, deleted ${when(t.at * 1000)}, ${last(t)}`,
      onClick: (x: MouseEvent) => click(x, i, tile),
      onContextMenu: (x: MouseEvent) => {
        x.preventDefault();
        if (!picked().has(e.id)) (setPicked(new Set([e.id])), setHold(tile), (anchor = i));
        setMenu(null);
        queueMicrotask(() => setMenu({ x: x.clientX, y: x.clientY }));
      },
    };
  };
  const key = (x: KeyboardEvent) => {
    if (x.key === "Delete" && chosen().length && vault()?.owner && free()) wipe(chosen());
    else if (x.key === "Escape") (setPicked(new Set<string>()), setHold(false), setPicking(false));
    else if ((x.ctrlKey || x.metaKey) && x.key.toLowerCase() === "a") (setPicked(new Set(items().map((t) => t.id))), setHold(true));
    else return;
    x.preventDefault();
  };
  createEffect(on(cover, (open) => {
    if (open && narrow()) history.pushState({ ...history.state, panel: true }, "");
    else if (!open && history.state?.panel) history.back();
  }, { defer: true }));
  const back = () => cover() && !history.state?.panel && setCover(false);
  addEventListener("popstate", back);
  onCleanup(() => removeEventListener("popstate", back));
  createEffect(() => !chosen().length && setCover(false));

  const single = () => (hold() ? null : one());
  const Heading = (h: { by: By; label: string; class?: string }) => (
    <button class={h.class} aria-label={`Sort by ${h.label}${order().by === h.by ? `, now ${order().down ? "descending" : "ascending"}` : ""}`}
      onClick={() => setOrder((o) => ({ by: h.by, down: o.by === h.by ? !o.down : h.by === "at" || h.by === "size" }))}>
      {h.label}{order().by === h.by ? (order().down ? " ↓" : " ↑") : ""}
    </button>
  );
  const cells = (e: Entry) => {
    const t = () => of().get(e.id) ?? ({ from: "", at: 0, daysLeft: 0, size: 0 } as Trashed);
    return (
      <>
        <div class="name"><Icon name={kindOf(e)} />
          <Show when={narrow()} fallback={<Name text={e.name} />}><span class="two"><Name text={e.name} /><span class="cut where">{t().from === "/" ? "Top of the vault" : t().from}, {last(t())}</span></span></Show>
        </div>
        <span class="cut dim folder" title={t().from}>{t().from === "/" ? "Top of the vault" : t().from}</span>
        <span class="cut dim ago">{time(t().at * 1000)}</span>
        <span class="dim marks">{t().daysLeft ? plural(t().daysLeft, "day") : "none"}</span>
        <span class="right dim size">{size(t().size)}</span>
      </>
    );
  };
  const Bar = () => (
    <div class="bar" classList={{ "folder-bar": !picking(), picking: picking() }} role={picking() ? "group" : undefined} aria-label={picking() ? "Selection" : undefined}>
      <Show when={picking()} fallback={
        <>
          <div class="what"><b>Trash</b><span>{plural(items().length, "item")}</span></div>
          <Show when={items().length}><button class="btn" onClick={() => (setPicking(true), setPicked(new Set<string>()))}>Select</button><Emptying /></Show>
        </>
      }>
        <b class="grow" role="status">{plural(chosen().length, "item")} selected</b>
        <Menu label="Actions for the selection" items={what1()} onSelect={act} trigger={(t) => <button {...t} class="btn" disabled={!chosen().length || !free()}>Actions</button>} />
        <button class="btn" onClick={() => (setPicking(false), setPicked(new Set<string>()), setHold(false))}>Done</button>
      </Show>
    </div>
  );
  const Emptying = () => (
    <Show when={vault()?.owner && items().length}>
      <button class="btn danger" disabled={offline() || busy()} onClick={() => wipe(items(), true)}>Empty trash</button>
    </Show>
  );
  const Upper = () => (
    <>
      <div class="stage">
        <header class="top">
          <Show when={narrow()}><IconButton icon="left" label="Close the preview" onClick={() => setCover(false)} /></Show>
          <b class="cut">{single()?.name ?? (chosen().length > 1 && !hold() ? "Selection" : "Trash")}</b>
          <Show when={!single()}>
            <span class="pos">{hold() && chosen().length ? `${chosen().length} of ` : ""}{plural(!hold() && chosen().length > 1 ? chosen().length : items().length, "item")}</span>
            <Show when={coarse() && items().length}>
              <button class="btn" onClick={() => (picking() ? (setPicking(false), setPicked(new Set<string>()), setHold(false)) : (setPicking(true), setHold(true)))}>{picking() ? "Done" : "Select"}</button>
            </Show>
            <Show when={items().length}><Picker grid={tiled()} onPick={(g) => (setTiled(g), localStorage.setItem("view", g ? "grid" : "list"))} /></Show>
          </Show>
        </header>
        <Show when={single()?.id} keyed fallback={
          <Show when={items().length} fallback={<Show when={read.latest}><State><h2>The trash is empty</h2><p>What you move to the trash stays here for 30 days and can be put back.</p></State></Show>}>
            <Spread items={!hold() && chosen().length > 1 ? chosen().map(entry) : rows()} label="Items in the preview" grid={tiled()} place="trash" attrs={attrs(true)} cells={cells}
              under={(e) => <span class="cut">{of().get(e.id) ? last(of().get(e.id)!) : ""}</span>} onOpen={(e) => (setPicked(new Set([e.id])), setHold(false))} onToggle={(e) => (toggle(e.id), setHold(true))} onKey={key} />
          </Show>
        }>
          {(id) => <div class="show"><div class="held"><Picture entry={entry(of().get(id)!)} role={of().get(id)!.media === "image-previews" ? "preview" : "poster"} /></div></div>}
        </Show>
      </div>
      <aside class="details" aria-label="Details">
        <Part title={chosen().length > 1 ? "Selection" : one() ? (one()!.kind === "folder" ? "Folder" : "File") : "Trash"} class="who">
          <div class="id">
            <Show when={chosen().length < 2}><Icon name={one() ? kindOf(one()!) : "trash"} /></Show>
            <h3 class="grow whole">{chosen().length > 1 ? `${chosen().length} items selected` : (one()?.name ?? "Trash")}</h3>
          </div>
        </Part>
        <Part title="Properties" body="props">
          <dl class="facts">
            <Show when={one()} fallback={<><Show when={!chosen().length}><dt>Holds</dt><dd>{plural(items().length, "item")}</dd></Show>
              <dt>{chosen().length ? "Total size" : "Size"}</dt><dd>{size(chosen().length ? chosen().reduce((n, t) => n + t.size, 0) : read.latest?.size)}</dd></>}>
              {(t) => (
                <>
                  <dt>Kind</dt><dd>{kindWord(t())}</dd>
                  <dt>Size</dt><dd>{size(t().size)}</dd>
                  <dt>Was in</dt><dd>{t().from === "/" ? "Top of the vault" : t().from}</dd>
                  <dt>Deleted</dt><dd>{when(t().at * 1000)}</dd>
                  <dt>Stays</dt><dd>{t().daysLeft ? plural(t().daysLeft, "more day") : "until the next cleanup"}</dd>
                </>
              )}
            </Show>
          </dl>
        </Part>
        <Show when={chosen().length ? what1().length : vault()?.owner && items().length}>
          <Part title="Actions" class="do" body="acts">
            <Show when={chosen().length} fallback={<Emptying />}>
              <For each={what1()}>{(a) => <button class="btn" classList={{ danger: a.danger }} disabled={!free()} onClick={() => act(a.id)}>{a.label}</button>}</For>
            </Show>
          </Part>
        </Show>
      </aside>
    </>
  );
  return (
    <div class="files">
      <h1 class="sr">Trash</h1>
      <div class="bar tools">
        <TopName />
        <div class="crumbs"><b>Trash</b></div>
        <SearchElsewhere />
        <button class="btn" aria-label="New folder" disabled title="Nothing can be added to the trash"><Icon name="newfolder" /><span class="label-wide">New folder</span></button>
        <button class="btn primary" aria-label="Upload" disabled title="Nothing can be added to the trash"><Icon name="upload" /><span class="label-wide">Upload</span></button>
      </div>
      <Halves cover={cover() && !!one()} taps={picking()} upper={<Upper />} bar={<Bar />}>
        <div class="content stacked far">
          <Loaded of={read} retry={() => void refetch()}>
            <div class="head cols">
              <Heading by="name" label="Name" />
              <Heading by="from" label="Was in" class="folder" />
              <Heading by="at" label="Deleted" class="ago" />
              <span class="marks">Stays</span>
              <Heading by="size" label="Size" class="right size" />
            </div>
            <Show when={items().length} fallback={<Show when={narrow()} fallback={<p class="none">Nothing in here</p>}><State><h2>The trash is empty</h2><p>What you move to the trash stays here for 30 days and can be put back.</p></State></Show>}>
              <Spread items={rows()} label="Trash" id="trashed" grid={false} place="trash" attrs={attrs(false)} cells={cells} keys={setPicked1}
                onOpen={(e) => (setPicked(new Set([e.id])), setHold(false))} onToggle={(e) => toggle(e.id)} onKey={key} />
            </Show>
          </Loaded>
        </div>
      </Halves>
      <Show when={menu()} keyed>{(at) => <Menu label="Actions" at={at} items={what1()} onSelect={act} onClose={() => setMenu(null)} />}</Show>
      <Show when={choice()}>
        {(c) => (
          <Show when={c().gone} fallback={
            <Dialog title="This name is taken" onClose={() => setChoice(null)} footer={
              <>
                <button class="btn" onClick={() => setChoice(null)}>Leave in the trash</button>
                <button class="btn primary" disabled={busy()} onClick={() => void restore(c().list, { ...c().params, keepBoth: true })}>Keep both</button>
              </>
            }>
              <p>Another item is now where {what(c().list)} {c().list.length === 1 ? "goes, with the same name" : "go, with the name of one of them"}. Keep both adds a number to the name of what comes back.</p>
            </Dialog>
          }>
            <Dialog title="Its folder is gone" onClose={() => setChoice(null)} footer={
              <>
                <button class="btn" onClick={() => setChoice(null)}>Leave in the trash</button>
                <button class="btn" disabled={busy()} onClick={() => { setPlacing(c()); setChoice(null); }}>Choose a folder</button>
                <button class="btn primary" disabled={busy()} onClick={() => place(c(), vault()!.root)}>Put back at the top of the vault</button>
              </>
            }>
              <p>{c().list.length === 1 ? `The folder that held ${what(c().list)} is no longer in the vault.` : `For some of the ${what(c().list)}, the folder that held them is no longer in the vault. The others go back to theirs.`}</p>
            </Dialog>
          </Show>
        )}
      </Show>
      <Show when={placing()}>
        {(c) => <FolderPicker title={`Where to put ${what(c().list)}?`} button="Put back here" exclude={[]} onClose={() => setPlacing(null)} onPick={(id) => place(c(), id)} />}
      </Show>
      <Show when={purge()}>
        {(q) => (
          <Dialog title={q().all ? "Empty the trash?" : `Delete ${what(q().list)} forever?`} alert onClose={() => setPurge(null)} footer={
            <>
              <button class="btn" onClick={() => setPurge(null)}>{q().all || q().list.length > 1 ? "Keep them" : "Keep it"}</button>
              <button class="btn danger" disabled={busy()} onClick={async () => {
                setBusy(true);
                const { list, all } = q();
                await attempt(async () => {
                  await change("purgeItem", { ids: list.map((t) => t.id), trashed: list.map((t) => t.trashed) });
                  setPicked(new Set<string>());
                  say(all ? "The trash is empty." : `${what(list)} ${list.length === 1 ? "was" : "were"} deleted forever.`);
                });
                setBusy(false);
                setPurge(null);
              }}>{busy() ? "Deleting…" : q().all ? "Empty trash" : "Delete forever"}</button>
            </>
          }>
            <p>
              This removes {q().list.length > 1 ? `${plural(q().list.length, "item")}, everything in them` : q().list[0].kind === "folder" ? "the folder, everything in it" : "the file"} and
              every version, {size(q().size)} together. It cannot be undone.
            </p>
            <p class="dim">
              The storage is freed later, by a cleanup and after a waiting period{copies() ? ", at the other places too" : ""}. Independent backups keep
              their copies until their own time ends, and copies that someone already downloaded stay.
            </p>
          </Dialog>
        )}
      </Show>
    </div>
  );
}
