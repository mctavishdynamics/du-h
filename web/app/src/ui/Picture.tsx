// A preview picture, asked for while its item is in view only.

import { createEffect, createMemo, createSignal, on, onCleanup, Show } from "solid-js";
import type { Entry } from "../core/types";
import { Icon, kindOf } from "./parts";
import { core, epoch, onLock, remade, setPreviewed } from "./store";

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
    <Show when={url()} fallback={<Icon name={kindOf(p.entry)} />}>
      <img class={p.class} src={url()} alt="" draggable={false} />
    </Show>
  );
}
