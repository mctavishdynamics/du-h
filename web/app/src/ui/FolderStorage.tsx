// The storage for the new files of a folder. It shows only where the service
// spreads the files, or where a folder chose one before.

import { createResource, createSignal, For, Show } from "solid-js";
import { change, core, coverage, epoch, loadCoverage, offline, say } from "./store";
import { Dialog } from "./parts";
import { goesTo, takesNew } from "./copies";
import { plain } from "./format";

export interface Routing { id: string; own: string[]; targets: string[]; from: string | null; mayChange: boolean }

export function FolderStorage(p: { folder: string }) {
  const [now] = createResource(
    () => [p.folder, epoch()] as const,
    ([id]) => core.call<Routing>("folderPlacement", { id }).catch(() => null),
  );
  const [open, setOpen] = createSignal(false);
  const shown = () => {
    const r = now.latest;
    return r?.id === p.folder && (coverage()?.placement?.spread || r.own.length) ? r : null;
  };
  if (!coverage()) void loadCoverage();
  return (
    <Show when={shown()}>
      {(r) => (
        <section class="section">
          <h3>Storage for new files</h3>
          <p class="dim">{goesTo(r(), !!coverage()?.placement?.spread)}</p>
          <Show when={r().mayChange}>
            <div class="actions"><button class="btn" disabled={offline()} onClick={() => setOpen(true)}>Choose the storage</button></div>
          </Show>
          <Show when={open()}><Choose now={r()} onClose={() => setOpen(false)} /></Show>
        </section>
      )}
    </Show>
  );
}

function Choose(p: { now: Routing; onClose: () => void }) {
  const [to, setTo] = createSignal(p.now.own[0] ?? "");
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const save = async () => {
    setBusy(true);
    setError("");
    try {
      await change("placeFolder", { id: p.now.id, targets: to() ? [to()] : [] }, true);
      say("New files go there from now on.");
      p.onClose();
    } catch (e) {
      setError(plain(e));
    }
    setBusy(false);
  };
  const places = () => [{ id: "", label: "As the folder above" }, ...(coverage()?.targets.filter((t) => takesNew(t) && t.role !== "customer") ?? []).map((t) => ({ id: t.targetId, label: t.targetId }))];
  return (
    <Dialog title="Storage for new files" onClose={p.onClose} footer={
      <>
        <button class="btn" onClick={p.onClose}>Cancel</button>
        <button class="btn primary" disabled={busy() || offline()} onClick={() => void save()}>{busy() ? "Saving…" : "Save"}</button>
      </>
    }>
      <div role="radiogroup" aria-label="Storage">
        <For each={places()}>
          {(t) => <label class="line"><input type="radio" name="storage" checked={to() === t.id} onChange={() => setTo(t.id)} /> {t.label}</label>}
        </For>
      </div>
      <p class="small dim">Files that are there stay where they are. A storage that is full gives way to another.</p>
      <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
    </Dialog>
  );
}
