// What other devices are uploading into the open folder. Nothing here is
// saved yet, and each picture says so.

import { createEffect, createSignal, For, on, onCleanup, Show } from "solid-js";
import type { Uploading } from "../core/types";
import { size } from "./format";
import { core, folder, folderId, offline, refresh } from "./store";

type Shown = Uploading & { url: string };

export function UploadingHere() {
  const [list, setList] = createSignal<Shown[]>([]);
  const drop = (old: Shown[]) => old.forEach((u) => URL.revokeObjectURL(u.url));
  const show = (next: Uploading[]) => {
    const old = list();
    if (!old.length && !next.length) return;
    setList(next.map((u) => {
      const bytes = Uint8Array.from(atob(u.data), (c) => c.charCodeAt(0));
      return { ...u, url: URL.createObjectURL(new Blob([bytes], { type: "image/jpeg" })) };
    }));
    drop(old);
  };
  let turn = 0;
  const look = async () => {
    if (document.hidden || offline() || !folder()) return;
    const mine = ++turn;
    const next = await core.call("uploading", { folder: folderId() }).catch(() => null);
    // Without an answer nobody knows whether they go on.
    if (mine !== turn) return;
    if (!next) return show([]);
    const now = next.uploading as Uploading[];
    // One that ended may be saved: its file takes its place at once.
    const ended = list().some((u) => !now.some((n) => n.upload === u.upload));
    show(now);
    if (ended) void refresh();
  };
  // A change of the folder may be the end of an upload.
  createEffect(on(folderId, () => (turn++, show([]))));
  createEffect(on(folder, () => void look()));
  const timer = setInterval(() => void look(), 4000);
  onCleanup(() => (clearInterval(timer), turn++, drop(list())));
  return (
    <Show when={list().length}>
      <ul class="uploading" aria-label="Being uploaded by other devices, not saved yet">
        <For each={list()}>
          {(u) => (
            <li>
              <img src={u.url} alt="" draggable={false} />
              <span class="name">{u.name}</span>
              <span class="small dim">Provisional preview, not saved yet. {size(u.size)}{u.from ? ` from ${u.from}` : ""}</span>
            </li>
          )}
        </For>
      </ul>
    </Show>
  );
}
