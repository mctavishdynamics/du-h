// Chooses a folder of the vault in columns, as the file view has them.

import { createMemo, createSignal, For, onMount, Show } from "solid-js";
import { byName } from "./Layout";
import { Dialog, Icon } from "./parts";
import { attempt, core, title, vault } from "./store";

interface Dir { id: string; name: string; parent: string | null }

export function FolderPicker(p: {
  title: string;
  button: string;
  /** What moves: a folder cannot go into itself. */
  exclude: string[];
  /** The folder that holds the items already. */
  here?: string;
  onPick: (id: string) => void;
  onClose: () => void;
}) {
  const root = vault()!.root;
  const [dirs, setDirs] = createSignal<Map<string, Dir>>(new Map());
  const [ready, setReady] = createSignal(false);
  const [at, setAt] = createSignal(root);
  let box!: HTMLDivElement;
  const inside = createMemo(() => {
    const m = new Map<string, Dir[]>();
    for (const d of dirs().values()) if (d.parent) m.set(d.parent, [...(m.get(d.parent) ?? []), d]);
    for (const l of m.values()) l.sort(byName);
    return m;
  });
  const chain = (id: string) => {
    const out: Dir[] = [];
    for (let d = dirs().get(id); d && out.length < 1000; d = d.parent ? dirs().get(d.parent) : undefined) out.unshift(d);
    return out[0]?.id === root ? out : [{ id: root, name: "", parent: null }];
  };
  const way = createMemo(() => chain(at()));
  const barred = (id: string) => chain(id).some((d) => p.exclude.includes(d.id));
  const free = (id: string) => (inside().get(id) ?? []).filter((d) => !p.exclude.includes(d.id));
  const called = (d: Dir) => (d.id === root ? title() : d.name);
  const fine = () => ready() && at() !== p.here && !barred(at());
  const show = (id: string) => {
    if (barred(id)) return;
    setAt(id);
    settle(true);
  };
  const settle = (focus: boolean) =>
    requestAnimationFrame(() => {
      if (!box) return;
      box.scrollLeft = box.scrollWidth;
      box.querySelectorAll('[aria-selected="true"]').forEach((e) => e.scrollIntoView({ block: "nearest", inline: "nearest" }));
      if (focus) (box.querySelector<HTMLElement>('[tabindex="0"]') ?? box).focus({ preventScroll: true });
    });
  onMount(() => void attempt(async () => {
    const { folders } = (await core.call("folders")) as { folders: Dir[] };
    setDirs(new Map(folders.map((f) => [f.id, f])));
    if (p.here && dirs().has(p.here) && !barred(p.here)) setAt(p.here);
    setReady(true);
    settle(true);
  }));
  /** The one row that the Tab key reaches. */
  const stop = () => (at() === root ? free(root)[0]?.id : at());
  const keydown = (e: KeyboardEvent) => {
    if (e.key === "Enter") {
      e.preventDefault();
      if (fine()) p.onPick(at());
      return;
    }
    const parent = dirs().get(at())?.parent;
    const beside = parent ? free(parent) : [];
    const i = beside.findIndex((d) => d.id === at());
    const to = {
      ArrowDown: parent ? beside[i + 1]?.id : free(root)[0]?.id,
      ArrowUp: beside[i - 1]?.id,
      ArrowRight: free(at())[0]?.id,
      ArrowLeft: parent,
      Home: beside[0]?.id,
      End: beside.at(-1)?.id,
    }[e.key];
    if (to === undefined && !/^(Arrow|Home$|End$)/.test(e.key)) return;
    e.preventDefault();
    if (to) show(to);
  };
  return (
    <Dialog title={p.title} browses onClose={p.onClose} footer={
      <>
        <button class="btn" onClick={p.onClose}>Cancel</button>
        <button class="btn primary" disabled={!fine()} title={at() === p.here ? "It is in this folder already" : undefined} onClick={() => p.onPick(at())}>{p.button}</button>
      </>
    }>
      <nav class="path-row crumbs" aria-label="Path of the chosen folder">
        <For each={way()}>
          {(d, i) => (
            <>
              <Show when={i()}><Icon name="right" /></Show>
              <button class="cut" classList={{ here: d.id === at() }} aria-current={d.id === at() ? "page" : undefined} onClick={() => show(d.id)}>{called(d)}</button>
            </>
          )}
        </For>
      </nav>
      <div class="browser" ref={box} tabindex="-1" onKeyDown={keydown} aria-busy={!ready()}>
        <For each={way().map((d) => d.id)}>
          {(id, i) => {
            const list = () => inside().get(id) ?? [];
            return (
              <div class="column" tabindex="-1">
                <div class="title-row"><b class="cut">{called(dirs().get(id) ?? { id: root, name: "", parent: null })}</b></div>
                <Show when={list().length} fallback={<p class="none">{ready() ? "No folders in here" : "Reading the folders…"}</p>}>
                  <div role="listbox" aria-label={called(dirs().get(id)!)}>
                    <For each={list()}>
                      {(d, n) => (
                        <div role="option" class={`item way-row ${n() % 2 ? "" : "odd"}`} classList={{ way: d.id !== at() && way()[i() + 1]?.id === d.id }}
                          aria-selected={d.id === at()} aria-disabled={p.exclude.includes(d.id) ? "true" : undefined} tabindex={d.id === stop() ? 0 : -1}
                          onClick={() => show(d.id)}>
                          <div class="name"><Icon name="folder" /><span class="cut" title={d.name}>{d.name}</span></div>
                          <Show when={d.id === p.here}><span class="small">Here now</span></Show>
                          <Icon name="right" class="go" />
                        </div>
                      )}
                    </For>
                  </div>
                </Show>
              </div>
            );
          }}
        </For>
      </div>
    </Dialog>
  );
}
