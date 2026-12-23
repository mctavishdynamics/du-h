// First launch and unlock: sign in, what the operator sees, create or
// join, the recovery kit with its test, and the unlock passphrase.

import { createSignal, For, Match, onCleanup, Show, Switch, type JSX, type ParentProps } from "solid-js";
import { device } from "../core/device";
import { core, enter, forgetDevice, keepDevice, keepMark, phase, problem, say, signIn, start, unlock, vaults, config } from "./store";
import { plain, save } from "./format";

function Card(p: ParentProps<{ title: string; step?: number; of?: number }>) {
  return (
    <main class="gate">
      <div class="card">
        <Show when={p.of}>
          <div class="steps" aria-label={`Step ${p.step} of ${p.of}`} role="img">
            <For each={Array.from({ length: p.of! })}>{(_, i) => <i classList={{ on: i() < p.step! }} />}</For>
          </div>
        </Show>
        <h1>{p.title}</h1>
        {p.children}
      </div>
    </main>
  );
}

function Failure(p: { text: string }) {
  return (
    <Show when={p.text}>
      <p class="error" role="alert">
        {p.text}
      </p>
    </Show>
  );
}

/** The passphrase that seals the device in this browser. */
function Passphrase(p: { onDone: (pass: string) => Promise<void>; button: string; forgotten: string; children?: JSX.Element }) {
  const [a, setA] = createSignal("");
  const [b, setB] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  return (
    <form
      class="section"
      onSubmit={async (e) => {
        e.preventDefault();
        if (a().length < 10) return setError("Use at least 10 characters.");
        if (a() !== b()) return setError("The two entries differ.");
        setBusy(true);
        try {
          await p.onDone(a());
        } catch (x) {
          setError(plain(x));
          setBusy(false);
        }
      }}
    >
      {p.children}
      <p class="dim">
        This passphrase protects the device keys in this browser. It never leaves the browser and is not your account
        password. {p.forgotten}
      </p>
      <label class="field">
        Unlock passphrase, at least 10 characters
        <input class="input" type="password" autocomplete="new-password" value={a()} onInput={(e) => setA(e.currentTarget.value)} autofocus />
      </label>
      <label class="field">
        Repeat it
        <input class="input" type="password" autocomplete="new-password" value={b()} onInput={(e) => setB(e.currentTarget.value)} />
      </label>
      <Failure text={error()} />
      <button class="btn primary" disabled={busy()}>
        {busy() ? "Protecting keys" : p.button}
      </button>
    </form>
  );
}

const SEES = [
  ["Sees", "Your account, device identifiers and addresses, when you connect, and how much you store in pieces of which size."],
  ["Never sees", "File names, folder names, content, previews, checksums of your files, or any key."],
  ["Can do", "Withhold or delete data. It cannot read it or change it unnoticed, and a second copy protects you from loss."],
];

type Step = "choose" | "sees" | "pass" | "kit" | "test" | "join" | "joinpass";

export function Setup(p: { at?: Step }) {
  const [step, setStep] = createSignal<Step>(p.at ?? "choose");
  const [name, setName] = createSignal("My files");
  const [label, setLabel] = createSignal(`Browser on ${navigator.platform || "this computer"}`);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [saved, setSaved] = createSignal(false);
  const [kitPass, setKitPass] = createSignal("");
  const [protect, setProtect] = createSignal(false);
  const [pairing, setPairing] = createSignal<{ fingerprint: string; expiresAt: number } | null>(null);
  let poll = 0;
  onCleanup(() => clearInterval(poll));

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

  const [copied, setCopied] = createSignal(false);
  const copyCode = () =>
    run(async () => {
      try {
        await navigator.clipboard.writeText(pairing()!.fingerprint);
      } catch {
        throw new Error("This browser did not allow the copy. Select the code and copy it.");
      }
      setCopied(true);
      setTimeout(() => setCopied(false), 3000);
    });

  const join = () =>
    run(async () => {
      const p = await core.call("pair", { label: label() });
      setPairing(p);
      setStep("join");
      clearInterval(poll);
      poll = window.setInterval(async () => {
        try {
          const r = await core.call("pairStatus");
          if (r.state === "pending") return;
          clearInterval(poll);
          if (r.state === "paired") setStep("joinpass");
          else {
            setPairing(null);
            setError(r.state === "rejected" ? "The owner device rejected this browser." : "The request expired.");
          }
        } catch (e) {
          clearInterval(poll);
          setPairing(null);
          setError(plain(e));
        }
      }, 2000);
    });

  return (
    <Switch>
      <Match when={step() === "choose"}>
        <Card title="Set up this browser">
          <p class="dim">
            {vaults()
              ? "Your account has a vault already. Join it to see your files here."
              : "A vault holds your files, locked with keys that only your devices have. Create your first one here."}
          </p>
          <label class="field">
            Name of this device
            <input class="input" value={label()} onInput={(e) => setLabel(e.currentTarget.value)} />
          </label>
          <Failure text={error()} />
          <div class="actions">
            <button class="btn" classList={{ primary: vaults() === 0}} disabled={busy() || !label().trim()} onClick={() => setStep("sees")}>
              Create a new vault
            </button>
            <button class="btn" classList={{ primary: vaults() > 0 }} disabled={busy() || !label().trim()} onClick={() => void join()}>
              Join an existing vault
            </button>
          </div>
        </Card>
      </Match>
      <Match when={step() === "sees"}>
        <Card title="What the operator sees" step={1} of={4}>
          <ul class="see">
            <For each={SEES}>
              {([k, v]) => (
                <li>
                  <b>{k}</b>
                  <span>{v}</span>
                </li>
              )}
            </For>
          </ul>
          <p class="dim small">
            The protocol has not had its external review. Keep another copy of files you cannot replace. If you have the
            desktop app, create the vault there: it tests the recovery more thoroughly.
          </p>
          <div class="actions">
            <button class="btn primary" onClick={() => setStep("pass")}>
              Continue
            </button>
            <button class="btn" onClick={() => setStep("choose")}>
              Back
            </button>
          </div>
        </Card>
      </Match>
      <Match when={step() === "pass"}>
        <Card title="Your new vault" step={2} of={4}>
          <Passphrase
            button="Create the vault"
            forgotten="If you forget it and have no other device, only the recovery kit of the next step brings your files back."
            onDone={async (p) => {
              await core.call("createVault", { label: label().trim() });
              await keepDevice(p);
              // The vault works without a name; Settings can give it later.
              if (name().trim()) await core.call("nameVault", { name: name().trim() }).catch(() => {});
              setStep("kit");
            }}
          >
            <label class="field">
              Name of the vault
              <input class="input" value={name()} onInput={(e) => setName(e.currentTarget.value)} />
            </label>
          </Passphrase>
        </Card>
      </Match>
      <Match when={step() === "kit"}>
        <Card title="Save the recovery kit" step={3} of={4}>
          <p>
            The kit is one text file. With it and a copy of the storage, anyone can read every file; without it and
            without an enrolled device, nobody can, not the operator and not support.
          </p>
          <label class="check">
            <input type="checkbox" checked={protect()} onChange={(e) => setProtect(e.currentTarget.checked)} />
            <span>
              Protect the kit with a passphrase of its own. A forgotten kit passphrase makes the kit useless, so keep it
              apart from the kit.
            </span>
          </label>
          <Show when={protect()}>
            <label class="field">
              Kit passphrase
              <input class="input" type="password" autocomplete="off" value={kitPass()} onInput={(e) => setKitPass(e.currentTarget.value)} />
            </label>
          </Show>
          <Failure text={error()} />
          <div class="actions">
            <button
              class="btn"
              classList={{ primary: !saved() }}
              disabled={busy() || (protect() && kitPass().length < 8)}
              onClick={() =>
                void run(async () => {
                  const k = await core.call("exportKit", protect() ? { passphrase: kitPass() } : {});
                  const v = await core.call("vault");
                  save(`drive-recovery-kit-${v.vaultId.slice(0, 8)}.txt`, k.text);
                  await keepMark();
                  setSaved(true);
                })
              }
            >
              {busy() ? "Preparing" : saved() ? "Save it again" : "Save the kit"}
            </button>
            <button class="btn" classList={{ primary: saved() }} disabled={busy() || !saved()} onClick={() => (setError(""), setStep("test"))}>
              Continue
            </button>
            <Show when={!saved()}>
              <button class="btn quiet" disabled={busy()} onClick={() => void enter()}>
                Later
              </button>
            </Show>
          </div>
        </Card>
      </Match>
      <Match when={step() === "test"}>
        <Card title="Test the kit" step={4} of={4}>
          <p>
            Choose the kit from where you saved it. This browser then restores a small test file from storage with the
            kit alone. Keep a second copy of the kit somewhere else.
          </p>
          <label class="field">
            The saved kit
            <input
              class="input"
              type="file"
              accept=".txt,text/plain"
              onChange={(e) => {
                const f = e.currentTarget.files?.[0];
                if (!f || busy()) return;
                void run(async () => {
                  await core.call("verifyKit", {
                    kit: await f.text(),
                    ...(protect() ? { passphrase: kitPass() } : {}),
                  });
                  await enter();
                  say("The kit works. Your vault is ready.");
                });
              }}
            />
          </label>
          <Failure text={error()} />
          <p role="status" class="dim">{busy() ? "Restoring a test file with the kit" : ""}</p>
          <div class="actions">
            <button class="btn" onClick={() => setStep("kit")}>
              Back
            </button>
            <button class="btn quiet" onClick={() => void enter()}>
              Later: the kit stays untested
            </button>
          </div>
        </Card>
      </Match>
      <Match when={step() === "join"}>
        <Card title="Join your vault">
          <Show
            when={pairing()}
            fallback={
              <>
                <Failure text={error()} />
                <button class="btn primary" onClick={() => void join()}>
                  Ask again
                </button>
              </>
            }
          >
            <p>On a device that owns the vault, open Devices and enter this code there.</p>
            <div class="code" aria-label="Pairing code">
              {pairing()!.fingerprint}
            </div>
            <p class="dim">
              The code proves that the service did not put another key in between, so copy it only from this screen.
              Waiting for the owner device.
            </p>
            <button class="btn primary" onClick={() => void copyCode()}>
              {copied() ? "Copied" : "Copy the code"}
            </button>
            <Failure text={error()} />
          </Show>
          <button class="btn quiet" onClick={() => (clearInterval(poll), setPairing(null), setStep("choose"))}>
            Cancel
          </button>
        </Card>
      </Match>
      <Match when={step() === "joinpass"}>
        <Card title="Protect this device">
          <Passphrase
            button="Open the vault"
            forgotten="If you forget it, you join this browser again from your other device."
            onDone={async (p) => {
              await keepDevice(p);
              await enter();
            }}
          />
        </Card>
      </Match>
    </Switch>
  );
}

export function Unlock() {
  const [pass, setPass] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [forget, setForget] = createSignal(false);
  const [label, setLabel] = createSignal("");
  void device.get().then((d) => setLabel(d?.label ?? ""));
  return (
    <Card title="Unlock">
      <form
        class="section"
        onSubmit={async (e) => {
          e.preventDefault();
          setBusy(true);
          setError("");
          try {
            await unlock(pass());
          } catch (x) {
            const m = plain(x);
            setError(/decrypt|passphrase|wrong/i.test(m) && !/warning/.test(m) ? "The passphrase does not open this device." : m);
          }
          setBusy(false);
        }}
      >
        <label class="field">
          Unlock passphrase{label() ? ` for ${label()}` : ""}
          <input class="input" type="password" autocomplete="current-password" autofocus value={pass()} onInput={(e) => setPass(e.currentTarget.value)} aria-invalid={!!error()} />
        </label>
        <Failure text={error()} />
        <button class="btn primary" disabled={busy() || !pass()}>
          {busy() ? "Unlocking" : "Unlock"}
        </button>
      </form>
      <Show
        when={forget()}
        fallback={
          <button class="btn quiet" onClick={() => setForget(true)}>
            I forgot the passphrase
          </button>
        }
      >
        <p>
          Remove this device from the browser and pair it again from an owner device. If this browser is your only
          device, keep it: without another device or the recovery kit, the files are lost.
        </p>
        <button class="btn danger" onClick={() => void forgetDevice()}>
          Remove this device from the browser
        </button>
      </Show>
    </Card>
  );
}

export function Launch() {
  return (
    <Switch>
      <Match when={phase() === "loading"}>
        <main class="gate" aria-busy="true">
          <p class="dim">Opening</p>
        </main>
      </Match>
      <Match when={phase() === "unreachable"}>
        <Card title="The service is unreachable">
          <p class="dim">No answer from {location.host}. Your files are not affected.</p>
          <button class="btn primary" onClick={() => void start()}>
            Try again
          </button>
        </Card>
      </Match>
      <Match when={phase() === "signin"}>
        <Card title="Sign in">
          <p class="dim">
            Private storage for your files. Only your own devices can read them; this server cannot.
          </p>
          <p class="dim">
            Signing in at {config ? new URL(config.issuer).host : "your identity provider"} identifies your account. It
            does not unlock your files.
          </p>
          <Failure text={problem()} />
          <button class="btn primary" onClick={() => void signIn()}>
            Sign in
          </button>
        </Card>
      </Match>
      <Match when={phase() === "setup"}>
        <Setup />
      </Match>
      <Match when={phase() === "kit"}>
        <Setup at="kit" />
      </Match>
      <Match when={phase() === "unlock"}>
        <Unlock />
      </Match>
    </Switch>
  );
}
