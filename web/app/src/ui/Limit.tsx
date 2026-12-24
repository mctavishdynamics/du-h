// How many earlier versions the vault keeps: the rule, what it would delete,
// and the confirmation of the owner. Nothing goes before that.

import { createSignal, For, Show } from "solid-js";
import { change, core, offline, say } from "./store";
import { Dialog, Setting, Standing } from "./parts";
import { plain, plural, size, time } from "./format";

export interface Rule { keep: "all" | "last" | "days"; n?: number; id?: string | null; confirmed?: boolean }
export interface Limit {
  rule: Rule;
  waits: boolean;
  staysDays: number | null;
  versions: number;
  files: number;
  bytes: number;
  list: { id: string; path: string; bytes: number; versions: { version: string; at: number | null; replacedAt: number | null; bytes: number }[] }[];
}

/** The rule as one sentence. */
const said = (r: Rule) =>
  r.keep === "last" ? (r.n === 1 ? "Only the current version of each file stays" : `The newest ${r.n} versions of each file stay, the current one among them`)
    : r.keep === "days" ? `An earlier version stays for ${plural(r.n!, "day")} after another one replaced it`
      : "Every version stays until you delete it";

/** The first thing on the page while a rule waits. */
export function LimitWaits(p: { limit: Limit }) {
  const [open, setOpen] = createSignal(false);
  return (
    <>
      <Standing flag="stored" mark="pending" title="The limit for earlier versions waits for you"
        actions={<button class="btn" disabled={offline()} onClick={() => setOpen(true)}>Look and confirm</button>}>
        {said(p.limit.rule)}. Nothing is deleted by it before you confirm what goes.
      </Standing>
      <Show when={open()}><SetLimit now={p.limit} look onClose={() => setOpen(false)} /></Show>
    </>
  );
}

export function LimitSetting(p: { limit: Limit }) {
  const [open, setOpen] = createSignal(false);
  return (
    <section class="section">
      <h2>Earlier versions</h2>
      <ul class="table">
        <Setting title={said(p.limit.rule)} text={p.limit.waits ? "This rule waits for your confirmation. Until then every version stays." : "The current version of a file never goes, and the trash has its own time."}>
          <button class="btn" disabled={offline()} onClick={() => setOpen(true)}>Change the limit</button>
        </Setting>
      </ul>
      <Show when={open()}><SetLimit now={p.limit} onClose={() => setOpen(false)} /></Show>
    </section>
  );
}

/** Asks for the rule, shows what goes, and confirms exactly that. `look`
 *  begins with what the present rule would delete. */
function SetLimit(p: { now: Limit; look?: boolean; onClose: () => void }) {
  const [keep, setKeep] = createSignal(p.now.rule.keep);
  const [n, setN] = createSignal({ last: "10", days: "90", [p.now.rule.keep]: String(p.now.rule.n ?? "") } as Record<string, string>);
  const [shown, setShown] = createSignal<Limit | null>(p.look ? p.now : null);
  const [note, setNote] = createSignal("");
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    setError("");
    try {
      await work();
    } catch (e) {
      setError(plain(e));
    }
    setBusy(false);
  };
  const rule = (): Rule => (keep() === "all" ? { keep: "all" } : { keep: keep(), n: Number(n()[keep()]) });
  const preview = () => {
    const r = rule();
    if (r.keep !== "all" && !(Number.isInteger(r.n) && r.n! >= 1 && r.n! <= 100_000)) return void setError("Give a whole number from 1 to 100000.");
    setNote("");
    void run(async () => {
      if (r.keep === "all") {
        await change("setVersionLimit", { ...r }, true);
        say("Every version stays from now on.");
        return p.onClose();
      }
      await core.call("refresh");
      setShown(await core.call<Limit>("previewVersionLimit", { ...r }));
    });
  };
  const confirm = () =>
    run(async () => {
      const seen = shown()!;
      const { keep, n } = seen.rule;
      await change("setVersionLimit", { keep, n }, true);
      const now = await core.call<Limit>("versionLimit");
      const same = (l: Limit) => JSON.stringify([l.rule.keep, l.rule.n, l.versions, l.list.map((f) => f.versions.map((v) => v.version))]);
      if (same(now) !== same(seen)) {
        setNote("The vault changed meanwhile. This is what would go now.");
        return void setShown(now);
      }
      let gone = 0;
      if (now.waits || now.versions) gone = (await change("confirmVersionLimit", { id: now.rule.id }))?.purged ?? 0;
      // The service stored a part of it late; the rest has the rule's new mark.
      const rest = await core.call<Limit>("versionLimit");
      if (!rest.waits && rest.versions) gone += (await change("confirmVersionLimit", { id: rest.rule.id }))?.purged ?? 0;
      say(seen.versions ? `The limit is set, and ${plural(Math.max(gone, seen.versions), "earlier version")} ${Math.max(gone, seen.versions) === 1 ? "is" : "are"} deleted for good. A cleanup frees the storage.` : "The limit is set.");
      p.onClose();
    });
  return (
    <Show when={shown()} fallback={
      <Dialog title="How many versions stay?" onClose={p.onClose}>
        <form class="section" onSubmit={(e) => (e.preventDefault(), preview())}>
          <div class="ways" role="radiogroup" aria-label="Which versions stay">
            <For each={[["all", "All versions", "Until you delete one."], ["last", "The newest versions of each file", "The current version is one of them."], ["days", "Earlier versions for some days", "They count from the day when another version took the place."]] as const}>
              {([id, name, text]) => (
                <label class="check">
                  <input type="radio" name="keep" checked={keep() === id} onChange={() => (setKeep(id), setError(""))} />
                  <span>{name}<br /><span class="dim">{text}</span></span>
                </label>
              )}
            </For>
          </div>
          <Show when={keep() !== "all"}>
            <label class="field">{keep() === "last" ? "Versions of each file" : "Days"}
              <input class="input" type="number" min="1" max="100000" inputmode="numeric" value={n()[keep()]} onInput={(e) => { const v = e.currentTarget.value; setN((x) => ({ ...x, [keep()]: v })); }} aria-invalid={!!error()} />
            </label>
          </Show>
          <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
          <footer>
            <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
            <button class="btn primary" disabled={busy()}>{keep() === "all" ? "Keep all" : busy() ? "Looking…" : "Show what goes"}</button>
          </footer>
        </form>
      </Dialog>
    }>
      {(l) => (
        <Dialog title={l().versions ? `Delete ${plural(l().versions, "earlier version")} for good?` : "Nothing goes now"} alert wide onClose={p.onClose} footer={
          <>
            <button class="btn" onClick={p.onClose}>Not now</button>
            <button class="btn" classList={{ danger: !!l().versions, primary: !l().versions }} disabled={busy()} onClick={() => void confirm()}>
              {busy() ? "Setting…" : l().versions ? "Set the limit and delete" : "Set the limit"}
            </button>
          </>
        }>
          <Show when={note()}><p class="stalled" role="status">{note()}</p></Show>
          <p>{said(l().rule)}.{l().versions ? ` Beyond that ${l().versions === 1 ? "is" : "are"} ${plural(l().versions, "version")} of ${plural(l().files, "file")}, ${size(l().bytes)}. ${l().versions === 1 ? "It goes" : "They go"} now and cannot be brought back.` : ""}</p>
          <Show when={l().staysDays}>{(days) => <p class="dim">Later a cleanup does this by itself. It leaves each version at least {plural(days(), "day")} after it was replaced.</p>}</Show>
          <Show when={l().list.length}>
            <ul class="table" aria-label="What goes">
              <For each={l().list.slice(0, 100)}>
                {(f) => (
                  <li class="line">
                    <span class="grow">
                      <span class="lead file-name">{f.path}</span><br />
                      <span class="small dim">{plural(f.versions.length, "version")}, from {f.versions.slice(0, 3).map((v) => time((v.at ?? 0) * 1000) || "an unknown time").join("; ")}{f.versions.length > 3 ? ` and ${f.versions.length - 3} more` : ""}</span>
                    </span>
                    <span class="dim">{size(f.bytes)}</span>
                  </li>
                )}
              </For>
            </ul>
            <Show when={l().files > 100}><p class="dim">And {plural(l().files - 100, "more file", "more files")}.</p></Show>
          </Show>
          <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
        </Dialog>
      )}
    </Show>
  );
}
