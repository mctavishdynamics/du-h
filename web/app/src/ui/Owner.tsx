// Owner devices: the notice while there is only one, the approval of a
// request, and the request of this browser to own the vault too.

import { createResource, createSignal, onCleanup, onMount, Show } from "solid-js";
import { change, core, loadAsks, offline, say, setEpoch, temporary, vault, type Ask } from "./store";
import { Dialog, Standing } from "./parts";
import { plain, when } from "./format";

const CAN: Record<string, string> = { read: "read", contribute: "add and change files", derive: "make previews", verify: "verify files" };
/** What a device may do, in words. An owner device may do everything. */
export const can = (c: string) =>
  c.split(",").includes("manage") ? "Owns the vault" : `Can ${c.split(",").map((x) => CAN[x] ?? x).join(", ")}`;

/** With one owner device, its loss ends the administration of the vault. */
export function OnlyOwner(p: { asks: boolean }) {
  const [asking, setAsking] = createSignal(false);
  return (
    <>
      <Show when={vault()?.ownerDevices === 1 && !p.asks}>
        <Standing flag="recoverable" mark={vault()!.owner ? "pending" : "hollow"} title="Only one device owns this vault" actions={
          <Show when={!vault()!.owner && !temporary()}>
            <button class="btn primary" disabled={offline()} onClick={() => setAsking(true)}>Make this one an owner</button>
          </Show>
        }>
          {vault()!.owner
            ? "It is this browser, and a browser loses its keys when its data is cleared. Then nobody can add or remove devices any more. On another device of yours, open Devices and choose Make this one an owner."
            : temporary()
              ? "If that device is lost, nobody can add or remove devices any more. Make another device of yours an owner, too."
              : "If that device is lost, nobody can add or remove devices any more. Make this browser an owner too if it is yours alone."}
        </Standing>
      </Show>
      <Show when={asking()}><AskOwner onClose={() => setAsking(false)} /></Show>
    </>
  );
}

export function AskOwner(p: { onClose: () => void }) {
  const [code, setCode] = createSignal<{ request: string; fingerprint: string; expiresAt: number } | null>(null);
  const [error, setError] = createSignal("");
  const [copied, setCopied] = createSignal(false);
  let timer = 0;
  let open = true;
  onCleanup(() => ((open = false), clearInterval(timer)));
  const stop = (text: string) => (clearInterval(timer), setCode(null), setError(text));
  const ask = async () => {
    setError("");
    try {
      setCode(await core.call("askOwner"));
    } catch (e) {
      return void setError(plain(e));
    }
    if (!open) return;
    timer = window.setInterval(async () => {
      try {
        const { state } = await core.call("ownerStatus", { request: code()!.request });
        if (state === "pending" || !open) return;
        if (state !== "owner") return stop(state === "rejected" ? "The owner device rejected the request." : "The request expired.");
        clearInterval(timer);
        await change("refresh", {});
        setEpoch((n) => n + 1);
        say("This browser owns the vault now, too.");
        p.onClose();
      } catch (e) {
        // The next look may find the service again.
        if (code() && Date.now() > code()!.expiresAt * 1000) stop(plain(e));
      }
    }, 3000);
  };
  onMount(() => void ask());
  return (
    <Dialog title="Make this browser an owner" onClose={p.onClose} footer={
      <>
        <button class="btn" onClick={p.onClose}>{code() ? "Stop waiting" : "Close"}</button>
        <Show when={code()} fallback={<Show when={error()}><button class="btn primary" onClick={() => void ask()}>Ask again</button></Show>}>
          <button class="btn primary" onClick={() => void navigator.clipboard.writeText(code()!.fingerprint).then(() => setCopied(true), () => setError("This browser did not allow the copy. Select the code and copy it."))}>{copied() ? "Copied" : "Copy the code"}</button>
        </Show>
      </>
    }>
      <Show when={code()}>
        <p>On the device that owns the vault, open Devices and enter this code there.</p>
        <div class="code" aria-label="Pairing code">{code()!.fingerprint}</div>
        <p class="waiting-for" role="status">Waiting for the owner device. The request ends {when(code()!.expiresAt * 1000)}.</p>
      </Show>
      <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
    </Dialog>
  );
}

/** Approves a request. The owner types the code; owning the vault is a
 *  choice of its own. `known` is the name of a device that is in it already. */
export function Approve(p: { ask: Ask; known?: string; onClose: () => void }) {
  const [code, setCode] = createSignal("");
  const [label, setLabel] = createSignal(p.known ?? "");
  const [owner, setOwner] = createSignal(false);
  const [person] = createResource(async () => {
    if (!p.ask.member) return null;
    const { people } = await core.call<{ people: { member: string; name: string | null }[] }>("people");
    return people.find((x) => x.member === p.ask.member)?.name ?? null;
  });
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  // In a shared folder the invitation says what a person may do.
  const asksToOwn = () => !p.ask.member && p.ask.capabilities.split(",").includes("manage");
  return (
    <Dialog title={p.known ? "Another owner device" : "Approve a new device"} onClose={p.onClose}>
      <form class="section" onSubmit={async (e) => {
        e.preventDefault();
        setBusy(true);
        setError("");
        try {
          await core.call("approvePairing", { request: p.ask.request, code: code(), label: label().trim(), owner: owner() });
          void loadAsks();
          await change("refresh", {}).catch(() => {});
          say(`${label().trim()} ${owner() ? "owns this vault now, too." : p.ask.member ? "may now open this folder." : "may now open this vault."}`);
          p.onClose();
        } catch (x) {
          setError(plain(x));
        }
        setBusy(false);
      }}>
        <Show when={person()}><p>A device of <b>{person()}</b>. Let them tell you the code in person or on a call.</p></Show>
        <p>Look at {p.known ?? "the new device"} and type or paste the code that it shows. {p.ask.member ? "If you did not expect them now, reject the request." : "Never use a code that someone sent you. If you did not start this yourself, reject the request."}</p>
        <label class="field">Code on {p.known ?? "the new device"}
          <input class="input mono" autocomplete="off" spellcheck={false} value={code()} onInput={(e) => (setCode(e.currentTarget.value.toUpperCase()), setError(""))} aria-invalid={!!error()} placeholder="XXXXX XXXXX XXXXX XXXXX" />
        </label>
        <Show when={!p.known}>
          <label class="field">Name for the device
            <input class="input" value={label()} onInput={(e) => setLabel(e.currentTarget.value)} />
          </label>
        </Show>
        <Show when={asksToOwn()} fallback={<p class="dim">{can(p.ask.capabilities).replace(/^Can/, "It will be able to")}. It cannot add devices or delete files for good.</p>}>
          <label class="check">
            <input type="checkbox" checked={owner()} onChange={(e) => setOwner(e.currentTarget.checked)} />
            <span>
              Make it an owner device<br />
              <span class="dim">
                An owner device can add and remove every device, this one too, and delete files for good. Do this only for a device of your own.
                {p.known ? "" : " Without this choice it can read, add and change files."}
              </span>
            </span>
          </label>
        </Show>
        <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
        <footer>
          <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
          <button class="btn primary" disabled={busy() || code().replace(/[^A-Z0-9]/g, "").length < 20 || !label().trim() || (!!p.known && !owner())}>{busy() ? "Approving…" : "Approve"}</button>
        </footer>
      </form>
    </Dialog>
  );
}
