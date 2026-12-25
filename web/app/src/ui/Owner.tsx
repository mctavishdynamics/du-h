// Devices with full access, which the code calls owner devices: the notice
// while there is only one, the approval of a request, and the request of this
// browser for full access. The person owns the vault, never a device.

import { createResource, createSignal, onCleanup, onMount, Show } from "solid-js";
import { change, core, loadAsks, offline, say, setEpoch, temporary, vault, type Ask } from "./store";
import { Dialog, Standing } from "./parts";
import { plain, when } from "./format";

const CAN: Record<string, string> = { read: "read", contribute: "add and change files", derive: "make previews", verify: "verify files" };
/** What a device may do, in words. An owner device may do everything. */
export const can = (c: string) =>
  c.split(",").includes("manage") ? "Full access" : `Can ${c.split(",").map((x) => CAN[x] ?? x).join(", ")}`;

/** With one owner device, its loss ends the administration of the vault. */
export function OnlyOwner(p: { asks: boolean; others: boolean }) {
  const [asking, setAsking] = createSignal(false);
  return (
    <>
      <Show when={vault()?.ownerDevices === 1 && !p.asks}>
        <Standing flag="recoverable" mark={vault()!.owner ? "pending" : "hollow"} title={vault()!.owner ? "Only this browser has full access" : "Only one device has full access"} actions={
          <Show when={!vault()!.owner && !temporary()}>
            <button class="btn primary" disabled={offline()} onClick={() => setAsking(true)}>Get full access</button>
          </Show>
        }>
          {vault()!.owner
            ? `A browser loses its keys when its data is cleared. Then no device can be added or removed any more. ${p.others
              ? "Your other devices can use the files, but they have limited access. On one of them, open Devices and choose Get full access."
              : "Join with another device of yours, and give it full access here."}`
            : temporary()
              ? "If that device is lost, no device can be added or removed any more. Give another device of yours full access, too."
              : "This browser can use the files, but it cannot add or remove devices. If the other device is lost, nothing can. Get full access here too if this browser is yours alone."}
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
        if (state !== "owner") return stop(state === "rejected" ? "The other device rejected the request." : "The request expired.");
        clearInterval(timer);
        await change("refresh", {});
        setEpoch((n) => n + 1);
        say("This browser has full access now.");
        p.onClose();
      } catch (e) {
        // The next look may find the service again.
        if (code() && Date.now() > code()!.expiresAt * 1000) stop(plain(e));
      }
    }, 3000);
  };
  onMount(() => void ask());
  return (
    <Dialog title="Full access for this browser" onClose={p.onClose} footer={
      <>
        <button class="btn" onClick={p.onClose}>{code() ? "Stop waiting" : "Close"}</button>
        <Show when={code()} fallback={<Show when={error()}><button class="btn primary" onClick={() => void ask()}>Ask again</button></Show>}>
          <button class="btn primary" onClick={() => void navigator.clipboard.writeText(code()!.fingerprint).then(() => setCopied(true), () => setError("This browser did not allow the copy. Select the code and copy it."))}>{copied() ? "Copied" : "Copy the code"}</button>
        </Show>
      </>
    }>
      <Show when={code()}>
        <p>On a device with full access, open Devices and enter this code there.</p>
        <div class="code" aria-label="Pairing code">{code()!.fingerprint}</div>
        <p class="waiting-for" role="status">Waiting for the approval. The request ends {when(code()!.expiresAt * 1000)}.</p>
      </Show>
      <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
    </Dialog>
  );
}

/** Approves a request. The person types the code. A device of their
 *  own gets full access unless they turn it off here. `known` is the name of
 *  a device that is in the vault already. */
export function Approve(p: { ask: Ask; known?: string; onClose: () => void }) {
  const [code, setCode] = createSignal("");
  const [label, setLabel] = createSignal(p.known ?? "");
  // In a shared folder the invitation says what a person may do.
  const asksForAll = () => !p.ask.member && p.ask.capabilities.split(",").includes("manage");
  const [owner, setOwner] = createSignal(asksForAll());
  const [person] = createResource(async () => {
    if (!p.ask.member) return null;
    const { people } = await core.call<{ people: { member: string; name: string | null }[] }>("people");
    return people.find((x) => x.member === p.ask.member)?.name ?? null;
  });
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  return (
    <Dialog title={p.known ? `Full access for ${p.known}` : "Approve a new device"} onClose={p.onClose}>
      <form class="section" onSubmit={async (e) => {
        e.preventDefault();
        setBusy(true);
        setError("");
        try {
          await core.call("approvePairing", { request: p.ask.request, code: code(), label: label().trim(), owner: owner() });
          void loadAsks();
          await change("refresh", {}).catch(() => {});
          say(`${label().trim()} ${owner() ? "has full access now." : p.ask.member ? "may now open this folder." : "may now open this vault."}`);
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
        <Show when={asksForAll()} fallback={<p class="dim">{can(p.ask.capabilities).replace(/^Can/, "It will be able to")}. It cannot add devices or delete files for good.</p>}>
          <Show when={!p.known} fallback={<p class="dim">It can then also add and remove devices, this one too, and delete files for good.</p>}>
            <label class="check">
              <input type="checkbox" checked={owner()} onChange={(e) => setOwner(e.currentTarget.checked)} />
              <span>
                Full access<br />
                <span class="dim">
                  {owner()
                    ? "It can also add and remove devices, this one too, and delete files for good. Turn this off for a device that is not yours alone."
                    : "Limited: it can read, add and change files. It cannot add or remove devices or delete files for good."}
                </span>
              </span>
            </label>
          </Show>
        </Show>
        <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
        <footer>
          <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
          <button class="btn primary" disabled={busy() || code().replace(/[^A-Z0-9]/g, "").length < 20 || !label().trim()}>{busy() ? "Approving…" : "Approve"}</button>
        </footer>
      </form>
    </Dialog>
  );
}
