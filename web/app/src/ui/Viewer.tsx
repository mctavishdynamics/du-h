// One picture over the whole window, with the pictures of the list beside it.

import * as dialog from "@zag-js/dialog";
import { normalizeProps, useMachine } from "@zag-js/solid";
import { createMemo, createSignal, createUniqueId, For, Show } from "solid-js";
import { Portal } from "solid-js/web";
import type { Entry } from "../core/types";
import { Picture } from "./Files";
import { IconButton } from "./parts";

export function Viewer(p: { list: Entry[]; at: string; onGo: (id: string) => void; onClose: () => void }) {
  const service = useMachine(dialog.machine, () => ({
    id: createUniqueId(),
    defaultOpen: true,
    onOpenChange: (d: { open: boolean }) => !d.open && p.onClose(),
  }));
  const api = createMemo(() => dialog.connect(service, normalizeProps));
  const index = createMemo((last: number) => {
    const i = p.list.findIndex((e) => e.id === p.at);
    return i < 0 ? Math.min(last, p.list.length - 1) : i;
  }, 0);
  const entry = () => p.list[index()] as Entry | undefined;
  const beside = () => [p.list[index() - 1], p.list[index() + 1]].filter(Boolean);
  const step = (n: number) => {
    const to = p.list[index() + n];
    if (to) p.onGo(to.id);
  };
  const [state, setState] = createSignal("");
  return (
    <Portal>
      <div {...api().getPositionerProps()} class="viewer">
        <div
          {...api().getContentProps()}
          onKeyDown={(e) => {
            const n = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -1, ArrowDown: 1 }[e.key];
            if (n) step(n);
            else if (e.key === " " && !(e.target as HTMLElement).closest("button")) p.onClose();
            else return;
            e.preventDefault();
          }}
        >
          <header>
            <h2 {...api().getTitleProps()} class="cut grow" title={entry()?.name}>{entry()?.name}</h2>
            <span class="small" role="status">{index() + 1} of {p.list.length}</span>
            <IconButton icon="close" label="Close the picture" onClick={p.onClose} />
          </header>
          <div class="stage" onClick={(e) => e.target === e.currentTarget && p.onClose()}>
            <IconButton icon="left" label="Previous picture" disabled={index() <= 0} onClick={() => step(-1)} />
            <Show when={entry()}>
              {(e) => <div class="one"><Picture entry={e()} role="preview" onState={setState} />
                <Show when={["pending", "failed"].includes(state())}><p>There is no preview of this picture yet.</p></Show></div>}
            </Show>
            <IconButton icon="right" label="Next picture" disabled={index() >= p.list.length - 1} onClick={() => step(1)} />
          </div>
          <div hidden><For each={beside()}>{(e) => <Picture entry={e} role="preview" />}</For></div>
        </div>
      </div>
    </Portal>
  );
}
