// A history that lost its end or splits. Nothing of the vault shows until its
// owner decides, and each way says exactly what it gives up.

import { createSignal, For, Show } from "solid-js";
import { decision, decide, forgetDecision, lock, lookAgain, resolve, type Head, type Way } from "./store";
import { Card, Failure } from "./Launch";
import { Dialog } from "./parts";
import { plain, plural, when } from "./format";

const short = (h: Head) => `Revision ${h.revision} (${h.digest.slice(0, 12)})`;
const who = (l: NonNullable<Way["removes"]>) => l.map((r) => `${r.label ?? r.device.slice(0, 8)}${r.owner ? ", a device with full access" : ""}`).join("; ");
/** Why a way is not open to an owner device; another device decides nothing. */
const barred = (w: Way) => (w.refused && !/^only a device with full access/.test(w.refused) ? w.refused : "");
const TITLE = {
  none: "", lost: "The history of this vault lost its end", fork: "The history of this vault splits", repair: "A change in this vault is not valid",
};

/** The words that confirm what is given up. */
export function Confirm(p: { keep: Head; confirm: string; abandon: Head[]; removes?: Way["removes"]; onClose: () => void; onDone: () => Promise<void> }) {
  const [typed, setTyped] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const ends = () => p.abandon.map((h) => h.revision).join(" and ");
  return (
    <Dialog title={`Go on from revision ${p.keep.revision}?`} alert onClose={p.onClose}>
      <form class="section" onSubmit={async (e) => {
        e.preventDefault();
        setBusy(true);
        setError("");
        try {
          await p.onDone();
        } catch (x) {
          setError(plain(x));
        }
        setBusy(false);
      }}>
        <p>The history that ends with revision {ends()} is given up. What was changed only there is no longer in the vault, on every device.</p>
        <Show when={p.removes?.length}><p>These devices are removed from the vault with it: {who(p.removes!)}.</p></Show>
        <p class="dim">Its records are kept and the recovery reader still lists them. It cannot be taken back.</p>
        <label class="field"><span>Type <b>{p.confirm}</b> to confirm</span>
          <input class="input" autocomplete="off" spellcheck={false} value={typed()} onInput={(e) => setTyped(e.currentTarget.value)} />
        </label>
        <Failure text={error()} />
        <footer>
          <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
          <button class="btn danger" disabled={busy() || typed().trim() !== p.confirm}>{busy() ? "Going on…" : "Give it up"}</button>
        </footer>
      </form>
    </Dialog>
  );
}

export function Decide() {
  const d = () => decision()!;
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [chosen, setChosen] = createSignal<Way | null>(null);
  const [copied, setCopied] = createSignal(false);
  const ways = () => d().choices ?? [];
  const line = () => `${d().last.revision} ${d().last.digest}`;
  const missing = () => {
    const from = (ways()[0]?.keep.revision ?? 0) + 1;
    return from >= d().last.revision ? `revision ${d().last.revision} is` : `the revisions ${from} to ${d().last.revision} are`;
  };
  const again = async () => {
    setBusy(true);
    setError("");
    try {
      await lookAgain();
    } catch (e) {
      setError(plain(e));
      await decide(undefined, true).catch(() => {});
    }
    setBusy(false);
  };
  return (
    <Card title={TITLE[d().kind]}>
      <Show when={d().kind === "lost"}>
        <p>
          This browser verified revision {d().last.revision}{d().lastVerifiedAt ? ` on ${when(d().lastVerifiedAt! * 1000)}` : ""}.
          The service now ends at revision {ways()[0]?.keep.revision}, so {missing()} missing.
        </p>
        <p>Do not decide in a hurry. If the operator can bring the missing end back, wait and look again: nothing is written until then.</p>
      </Show>
      <Show when={d().kind === "fork"}>
        <p>After revision {d().forkPoint} two devices went on without each other, or somebody changed the service. Only one of these ends can be the history of the vault.</p>
      </Show>
      <Show when={d().kind === "repair"}>
        <p>{d().bad?.label ?? "A device"} wrote revision {d().bad?.revision}, and no device can apply it. The vault shows what was before it and takes no change until {d().owner ? "you go on from there" : "a device with full access goes on from there"}.</p>
        <Show when={d().bad?.reason}><p class="small dim">The reason: {d().bad!.reason}.</p></Show>
      </Show>
      <p class="dim">{d().kind === "repair"
        ? "A damaged program or somebody with the keys of that device can write such a revision. Look at the device before you let it join again."
        : "Do not trust this service until you know why. Ask its operator, and keep every device that still has the files."}</p>
      <Show when={d().kind === "fork"}>
        <For each={ways()}>
          {(w) => (
            <section class="end">
              <dl class="facts">
                <dt>Ends with</dt><dd>{short(w.keep)}</dd>
                <Show when={w.revisions?.at(-1)}>
                  {(r) => <><dt>Written</dt><dd>{when(r().createdAt * 1000)}</dd><dt>By device</dt><dd>{r().label ?? r().device.slice(0, 8)}</dd></>}
                </Show>
                <Show when={w.revisions?.some((r) => r.names.length)}>
                  <dt>Names in it</dt><dd>{names(w)}</dd>
                </Show>
                <Show when={w.hasLast}><dt>This browser</dt><dd>Verified this one last</dd></Show>
                <Lost way={w} />
              </dl>
              <Show when={d().owner}>
                <div><button class="btn" disabled={busy() || !!w.refused} onClick={() => setChosen(w)}>Keep this one…</button></div>
              </Show>
            </section>
          )}
        </For>
      </Show>
      <Show when={d().kind !== "fork" && ways().some((w) => w.removes?.length || barred(w))}>
        <dl class="facts"><For each={ways()}>{(w) => <Lost way={w} />}</For></dl>
      </Show>
      <Show when={!d().owner}>
        <Show when={d().kind === "lost"} fallback={<p>Only a device with full access decides this. Open the vault there: it shows the same.</p>}>
          <p>Only a device with full access decides. Open Settings there, choose Decide beside Another device warns, and paste what this browser verified last:</p>
          <div class="command"><code>{line()}</code></div>
        </Show>
      </Show>
      <Failure text={error()} />
      <div class="actions">
        <button class="btn" classList={{ primary: d().kind !== "repair" || !d().owner }} disabled={busy()} onClick={() => void again()}>{busy() ? "Looking…" : d().kind === "repair" ? "Back to the files" : "Look again"}</button>
        <Show when={!d().owner && d().kind === "lost"}>
          <button class="btn" onClick={() => void navigator.clipboard.writeText(line()).then(() => setCopied(true), () => setError("This browser did not allow the copy. Select the line and copy it."))}>{copied() ? "Copied" : "Copy it"}</button>
        </Show>
        <Show when={d().owner && d().kind !== "fork"}>
          <For each={ways()}>{(w) => <button class="btn" classList={{ primary: d().kind === "repair" }} disabled={busy() || !!w.refused} onClick={() => setChosen(w)}>Go on from revision {w.keep.revision}…</button>}</For>
        </Show>
        <button class="btn quiet" onClick={() => (forgetDecision(), void lock())}>Lock</button>
      </div>
      <Show when={chosen()} keyed>
        {(w) => <Confirm keep={w.keep} confirm={w.confirm} abandon={w.abandon} removes={w.removes} onClose={() => setChosen(null)} onDone={() => resolve(w.keep, w.confirm)} />}
      </Show>
    </Card>
  );
}

/** The devices that lose their right, and why a way is not open. */
function Lost(p: { way: Way }) {
  return (
    <>
      <Show when={p.way.removes?.length}>
        <dt>Removes</dt><dd>{who(p.way.removes!)}</dd>
      </Show>
      <Show when={barred(p.way)}>{(why) => <><dt>Not possible here</dt><dd class="stalled">{plain(why())}</dd></>}</Show>
    </>
  );
}

function names(w: Way) {
  const all = [...new Set(w.revisions!.flatMap((r) => r.names))];
  return all.slice(0, 6).join(", ") + (all.length > 6 ? ` and ${plural(all.length - 6, "more", "more")}` : "");
}
