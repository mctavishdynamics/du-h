// How the vault is deployed: what the choice promises, and the consent of the
// owner to depend on the service as long as no other way to the storage
// passed its check. A browser has no such way itself.

import { createResource, createSignal, For, Show } from "solid-js";
import { change, core, epoch, offline, say, vault } from "./store";
import { Dialog, Setting, Standing } from "./parts";
import { plain } from "./format";

export interface Offer {
  choices: { id: string; title: string; guarantee: string; fits: boolean }[];
  suggested: string | null;
  depends: string;
}
interface Deployment extends Offer {
  profile: string | null;
  title: string | null;
  guarantee: string | null;
  waits: boolean;
  differs: boolean;
}

/** The choices that fit the storage of the service, and the consent. */
export function DeploymentChoice(p: { offer: Offer; chosen: string; agreed: boolean; onChoose: (id: string) => void; onAgree: (yes: boolean) => void }) {
  return (
    <div class="ways">
      <div role="radiogroup" aria-label="Where the files are kept">
        <For each={p.offer.choices.filter((c) => c.fits)}>
          {(c) => (
            <label class="check">
              <input type="radio" name="deployment" checked={p.chosen === c.id} onChange={() => p.onChoose(c.id)} />
              <span>{c.title}<br /><span class="dim">{c.guarantee}</span></span>
            </label>
          )}
        </For>
      </div>
      <p>{p.offer.depends}</p>
      <label class="check">
        <input type="checkbox" checked={p.agreed} onChange={(e) => p.onAgree(e.currentTarget.checked)} />
        <span>I understand and agree</span>
      </label>
    </div>
  );
}

/** The deployment of a vault that exists. What waits for the owner stands at
 *  the top of the page. The rest comes at its end, since it loads a moment
 *  later and would move what a person is about to press. */
export function DeploymentSetting(p: { waiting?: boolean }) {
  const [now, { refetch }] = createResource(
    () => vault()?.owner && epoch() + 1,
    () => core.call<Deployment>("profile").catch(() => null),
  );
  const [open, setOpen] = createSignal(false);
  const mine = () => (now.latest && !!p.waiting === (now.latest.waits || now.latest.differs) ? now.latest : null);
  const button = () => <button class="btn" disabled={offline()} onClick={() => setOpen(true)}>Choose</button>;
  return (
    <Show when={mine()}>
      {(d) => (
        <>
          <Show when={p.waiting} fallback={
            <section class="section">
              <h2>How the vault is deployed</h2>
              <ul class="table">
                <Setting title={d().title ?? "Chosen with a newer version of the drive"} text={`${d().guarantee ?? ""} ${d().depends}`.trim()}>{button()}</Setting>
              </ul>
            </section>
          }>
            <Standing flag="stored" mark="pending" title={d().differs ? "The storage is another one than you chose" : "Choose how this vault is deployed"} actions={button()}>{d().depends}</Standing>
          </Show>
          <Show when={open()}>
            <Choose now={d()} onClose={() => { setOpen(false); void refetch(); }} />
          </Show>
        </>
      )}
    </Show>
  );
}

function Choose(p: { now: Deployment; onClose: () => void }) {
  const fits = (id: string | null) => (p.now.choices.some((c) => c.fits && c.id === id) ? id! : "");
  const [chosen, setChosen] = createSignal(fits(p.now.profile) || fits(p.now.suggested));
  const [agreed, setAgreed] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const save = async () => {
    setBusy(true);
    setError("");
    try {
      await change("setProfile", { profile: chosen(), agree: agreed() });
      say("Every device of the vault knows it now.");
      p.onClose();
    } catch (e) {
      setError(plain(e));
    }
    setBusy(false);
  };
  return (
    <Dialog title="Where the files are kept" onClose={p.onClose} footer={
      <>
        <button class="btn primary" disabled={busy() || !agreed() || !chosen()} onClick={() => void save()}>{busy() ? "Saving…" : "Save"}</button>
        <button class="btn" onClick={p.onClose}>Cancel</button>
      </>
    }>
      <DeploymentChoice offer={p.now} chosen={chosen()} agreed={agreed()} onChoose={(id) => { setChosen(id); setAgreed(false); }} onAgree={setAgreed} />
      <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
    </Dialog>
  );
}
