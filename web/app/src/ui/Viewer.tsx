// One file over the whole window, with the files of the list beside it.

import * as dialog from "@zag-js/dialog";
import { normalizeProps, useMachine } from "@zag-js/solid";
import { createMemo, createUniqueId } from "solid-js";
import { Portal } from "solid-js/web";
import type { Entry } from "../core/types";
import { FileStage } from "./Panel";

export function Viewer(p: { list: Entry[]; at: string; big: boolean; onBig: (big: boolean) => void; onGo: (id: string) => void; onClose: () => void }) {
  let box!: HTMLDivElement;
  const service = useMachine(dialog.machine, () => ({
    id: createUniqueId(),
    defaultOpen: true,
    initialFocusEl: () => box.querySelector<HTMLElement>("[data-close]"),
    onOpenChange: (d: { open: boolean }) => !d.open && p.onClose(),
  }));
  const api = createMemo(() => dialog.connect(service, normalizeProps));
  return (
    <Portal>
      <div {...api().getPositionerProps()} class="viewer" ref={box}>
        <div {...api().getContentProps()}>
          <FileStage list={p.list} at={p.at} big={p.big} onBig={p.onBig} onGo={p.onGo} onClose={p.onClose} title={api().getTitleProps()} download />
        </div>
      </div>
    </Portal>
  );
}
