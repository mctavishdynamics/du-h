// A headless worker in the devices view: what it reports, and the orders of
// the owner.

import { createSignal, For, Show } from "solid-js";
import { when } from "./format";
import { Dialog } from "./parts";
import { attempt, core, offline, say } from "./store";

export interface WorkerState {
  followed: boolean;
  words: string[];
  order?: { mode: string; kinds: string[]; cores: number; memoryMiB: number; diskMiB: number; hours: string };
  report?: { at: number; state: string };
}

/** A device that only derives takes orders. One that adds files works for
 *  its own uploads. */
export function isWorker(capabilities: string) {
  const has = (c: string) => capabilities.split(",").some((x) => x.trim() === c);
  return has("derive") && !has("contribute") && !has("manage");
}

const KINDS = [
  ["previews", "Previews of pictures and documents"],
  ["video", "Copies and scrub sheets of videos"],
  ["index", "The search index"],
] as const;

export function Worker(p: { device: string; label: string; state?: WorkerState | null; changed: () => void; onLimits: () => void }) {
  const [busy, setBusy] = createSignal(false);
  const mode = () => p.state?.order?.mode ?? "run";
  const order = (change: object, done: string) =>
    attempt(async () => {
      setBusy(true);
      try {
        await core.call("orderWorker", { device: p.device, change });
        say(done);
        p.changed();
      } finally {
        setBusy(false);
      }
    });
  return (
    <div class="grow">
      <p class="small dim">{p.state?.words.join(" ")} {p.state?.report ? `Reported ${when(p.state.report.at * 1000)}.` : "It has not reported yet."}</p>
      <div class="actions" role="group" aria-label={`Orders for ${p.label}`}>
        <Show when={mode() !== "run"}><button class="btn" disabled={offline() || busy()} onClick={() => void order({ mode: "run" }, "The worker goes on when it sees the order.")}>Let it work</button></Show>
        <Show when={mode() !== "drain"}><button class="btn" disabled={offline() || busy()} onClick={() => void order({ mode: "drain" }, "The worker ends its job and takes no other.")}>Drain</button></Show>
        <Show when={mode() !== "pause"}><button class="btn" disabled={offline() || busy()} onClick={() => void order({ mode: "pause" }, "The worker stops when it sees the order.")}>Pause</button></Show>
        <button class="btn" disabled={offline() || busy()} onClick={p.onLimits}>Limits</button>
      </div>
    </div>
  );
}

/** It stays open while the list behind it is read again. */
export function WorkerLimits(p: { device: string; label: string; order?: WorkerState["order"]; onClose: () => void; changed: () => void }) {
  const [kinds, setKinds] = createSignal(new Set(p.order?.kinds ?? KINDS.map((k) => k[0])));
  const text = (n?: number) => (n ? String(n) : "");
  const [cores, setCores] = createSignal(text(p.order?.cores));
  const [memory, setMemory] = createSignal(text(p.order?.memoryMiB));
  const [disk, setDisk] = createSignal(text(p.order?.diskMiB));
  const [from, to] = p.order && p.order.hours !== "always" ? p.order.hours.split("-") : ["", ""];
  const [begin, setBegin] = createSignal(from!);
  const [end, setEnd] = createSignal(to!);
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const toggle = (k: string) => setKinds((s) => { const n = new Set(s); if (!n.delete(k)) n.add(k); return n; });
  const submit = async () => {
    if (!kinds().size) return void setError("Choose some work, or pause the worker.");
    if (!begin() !== !end()) return void setError("Give both times, or none.");
    setBusy(true);
    try {
      await core.call("orderWorker", { device: p.device, change: { kinds: [...kinds()], cores: Number(cores()), memoryMiB: Number(memory()), diskMiB: Number(disk()), hours: begin() ? `${begin()}-${end()}` : "always" } });
      say("The worker keeps to these limits when it sees the order.");
      p.changed();
      p.onClose();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog title={`Limits of ${p.label}`} onClose={p.onClose}>
      <form class="section" onSubmit={(e) => (e.preventDefault(), void submit())}>
        <div class="ways" role="group" aria-label="The work that it takes">
          <For each={KINDS}>{([k, words]) => <label class="check"><input type="checkbox" checked={kinds().has(k)} onChange={() => toggle(k)} /><span>{words}</span></label>}</For>
        </div>
        <label class="field">Most processor cores<input class="input" type="number" min="0" max="1024" value={cores()} onInput={(e) => setCores(e.currentTarget.value)} /></label>
        <label class="field">Most memory of a decoder, in MiB<input class="input" type="number" min="0" value={memory()} onInput={(e) => setMemory(e.currentTarget.value)} /></label>
        <label class="field">Most disk of a job, in MiB<input class="input" type="number" min="0" value={disk()} onInput={(e) => setDisk(e.currentTarget.value)} /></label>
        <label class="field">Takes jobs from, in its own time<input class="input" type="time" value={begin()} onInput={(e) => setBegin(e.currentTarget.value)} /></label>
        <label class="field">Takes jobs until<input class="input" type="time" value={end()} onInput={(e) => setEnd(e.currentTarget.value)} /></label>
        <p class="dim">An empty field is no limit.</p>
        <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
        <footer>
          <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
          <button class="btn primary" disabled={busy()}>{busy() ? "Setting…" : "Set"}</button>
        </footer>
      </form>
    </Dialog>
  );
}
