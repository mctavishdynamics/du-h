// Choosing a saved recovery kit. A kit says in its readable part whether it
// has a passphrase, so only such a kit asks for one.

import { createSignal, Show } from "solid-js";
import { Dialog, FileButton, Secret } from "./parts";
import { plain } from "./format";

export function KitFile(p: {
  label: string;
  busy?: string;
  primary?: boolean;
  disabled?: boolean;
  /** A passphrase that was typed for this kit a moment ago. */
  known?: string;
  use: (kit: string, passphrase?: string, file?: string) => Promise<unknown>;
  onError: (text: string) => void;
}) {
  const [busy, setBusy] = createSignal(false);
  const [asks, setAsks] = createSignal("");
  const [pass, setPass] = createSignal("");
  let name = "";
  const [error, setError] = createSignal("");
  const run = async (kit: string, passphrase?: string) => {
    setBusy(true);
    setError("");
    p.onError("");
    try {
      await p.use(kit, passphrase, name);
      setAsks("");
      setPass("");
    } catch (e) {
      if (asks()) setError(plain(e));
      else p.onError(plain(e));
    }
    setBusy(false);
  };
  const chosen = async (file: File) => {
    // A kit is a small text; anything large is another file.
    if (file.size > 1_000_000) return p.onError("This file is not a recovery kit.");
    name = file.name;
    const kit = await file.text();
    if (!/passphrase \(kept apart/.test(kit)) return run(kit);
    if (p.known) return run(kit, p.known);
    setError("");
    setAsks(kit);
  };
  return (
    <>
      <FileButton label={busy() ? (p.busy ?? p.label) : p.label} accept=".txt,text/plain" primary={p.primary} disabled={busy() || p.disabled} onFile={(f) => void chosen(f)} />
      <Show when={asks()}>
        <Dialog title="This kit has a passphrase" onClose={() => setAsks("")}>
          <form class="section" onSubmit={(e) => (e.preventDefault(), pass() ? void run(asks(), pass()) : setError("Type the passphrase of the kit."))}>
            <Secret label="Kit passphrase" autocomplete="off" value={pass()} onInput={setPass} error={error()} autofocus />
            <footer>
              <button type="button" class="btn" onClick={() => setAsks("")}>Cancel</button>
              <button class="btn primary" disabled={busy()}>{busy() ? (p.busy ?? "Working…") : "Continue"}</button>
            </footer>
          </form>
        </Dialog>
      </Show>
    </>
  );
}
