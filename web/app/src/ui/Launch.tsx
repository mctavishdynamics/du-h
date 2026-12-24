// First launch and unlock: sign in, what the operator sees, create or
// join, the recovery kit with its test, and the unlock passphrase.

import { DeploymentChoice, type Offer } from "./Deployment";
import { createSignal, For, Match, onCleanup, onMount, Show, Switch, type JSX, type ParentProps } from "solid-js";
import { device } from "../core/device";
import { change, core, enter, enterForNow, forgetBrowser, hold, holdHere, keepDevice, keepMark, made, parting, phase, problem, proceed, setPhase, say, setFirstSight, signIn, start, storing, unlock, untilStored, vaults, config } from "./store";
import { Decide } from "./Decide";
import { KitFile } from "./Kit";
import { KitOnly, ReaderOffer } from "./KitOnly";
import { Icon, Secret } from "./parts";
import { plain, save, when } from "./format";
import { acceptAccount, readAccount, StorageDialog, type Account } from "./Account";
import { SHARED } from "../core/place";
import { FirstJoin, SharesPage, Shut } from "./Shares";
import { unlocked } from "./shares";

/** The product and the server, on every page before the vault opens. */
function Brand() {
  return (
    <div class="brand">
      <Icon name="vault" />
      <b>Drive</b>
      <span class="dim">{location.host}</span>
      <a href="/help.html" target="_blank" rel="noopener">Help</a>
    </div>
  );
}

/** A name for this browser that its owner recognizes in a list. */
export function guess() {
  const ua = navigator.userAgent;
  const find = (list: [RegExp, string][]) => list.find(([r]) => r.test(ua))?.[1];
  const app = find([[/Edg/, "Edge"], [/Firefox|FxiOS/, "Firefox"], [/OPR/, "Opera"], [/Chrome|CriOS/, "Chrome"], [/Safari/, "Safari"]]) ?? "Browser";
  const os = find([[/iPhone/, "iPhone"], [/iPad/, "iPad"], [/Android/, "Android"], [/Windows/, "Windows"], [/Mac OS X/, "Mac"], [/CrOS/, "Chromebook"], [/Linux/, "Linux"]]);
  return os ? `${app} on ${os}` : app;
}

/** Whether a page of this kind was there already. */
let follows = false;
export function Card(p: ParentProps<{ title: string; step?: number; of?: number }>) {
  let title!: HTMLHeadingElement;
  // The button that led here is gone, and the keyboard would start anywhere.
  // A reader of the screen hears the new title.
  onMount(() => {
    if (follows) requestAnimationFrame(() => document.activeElement === document.body && title.focus());
    follows = true;
  });
  return (
    <main class="gate">
      <Brand />
      <div class="card">
        <Show when={p.of}>
          <div class="steps" aria-label={`Step ${p.step} of ${p.of}`} role="img">
            <For each={Array.from({ length: p.of! })}>{(_, i) => <i classList={{ on: i() < p.step! }} />}</For>
          </div>
        </Show>
        <h1 ref={title} tabIndex={-1}>{p.title}</h1>
        {p.children}
      </div>
    </main>
  );
}

export function Failure(p: { text: string }) {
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
  const [error, setError] = createSignal({ first: "", second: "" });
  return (
    <form
      class="section"
      onSubmit={async (e) => {
        e.preventDefault();
        if (a().length < 10) return setError({ first: "Use at least 10 characters.", second: "" });
        if (a() !== b()) return setError({ first: "", second: "The two entries differ." });
        setBusy(true);
        try {
          await p.onDone(a());
        } catch (x) {
          setError({ first: "", second: plain(x) });
          setBusy(false);
        }
      }}
    >
      {p.children}
      <p class="dim">
        This passphrase protects the device keys in this browser. It never leaves the browser and is not your account
        password. {p.forgotten}
      </p>
      <Secret label="Unlock passphrase, at least 10 characters" autocomplete="new-password" value={a()} onInput={setA} error={error().first} autofocus />
      <Secret label="Repeat it" autocomplete="new-password" value={b()} onInput={setB} error={error().second} />
      <div class="actions">
        <button class="btn primary" disabled={busy()}>
          {busy() ? "Protecting the keys…" : p.button}
        </button>
      </div>
    </form>
  );
}

const SEES = [
  ["Sees", "Your account, device identifiers and addresses, when you connect, and how much you store in pieces of which size."],
  ["Never sees", "File names, folder names, content, previews, checksums of your files, or any key."],
  ["Can do", "Withhold or delete data. It cannot read it or change it unnoticed, and a second copy on other storage protects you from loss."],
];

/** The keys of an approved device are only in this page until its
 *  passphrase protects them. */
export function Holding() {
  holdHere();
  return null;
}

/** What the page before this one left to say. */
const Parting = () => <Show when={parting()}><p role="status">{parting()}</p></Show>;

/** How a browser joins a vault. */
type How = "keep" | "own" | "now";
const HOWS: [How, string, string][] = [
  ["keep", "Keep it in this browser", "A passphrase protects its keys here."],
  ["own", "Keep it, and let it own the vault too", "It can then also add and remove devices. Only for a device of your own."],
  ["now", "Only until I close this tab", "For a computer that is not yours. This browser keeps nothing."],
];

type Step = "choose" | "code" | "sees" | "pass" | "kit" | "test" | "how" | "join" | "joinpass" | "kitonly" | "share";

export function Setup(p: { at?: Step }) {
  const [step, setStep] = createSignal<Step>(p.at ?? "choose");
  const [name, setName] = createSignal("My files");
  const [label, setLabel] = createSignal(guess());
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [how, setHow] = createSignal<How>("keep");
  const [offer, setOffer] = createSignal<Offer | null>(null);
  const [deployed, setDeployed] = createSignal("");
  const [agreed, setAgreed] = createSignal(false);
  const [saved, setSaved] = createSignal("");
  const [kitPass, setKitPass] = createSignal("");
  const [protect, setProtect] = createSignal(false);
  const [pairing, setPairing] = createSignal<{ fingerprint: string; expiresAt: number } | null>(null);
  let poll = 0;
  onCleanup(() => clearInterval(poll));

  const run = async (work: () => Promise<void>) => {
    const from = document.activeElement as HTMLElement | null;
    setBusy(true);
    setError("");
    try {
      await work();
    } catch (e) {
      setError(plain(e));
    }
    setBusy(false);
    // A button that was off for a moment lost the keyboard.
    if (document.activeElement === document.body && from?.isConnected) from.focus();
  };

  const [account, setAccount] = createSignal<Account | null>(null);
  const [code, setCode] = createSignal("");
  const [naming, setNaming] = createSignal(false);
  /** The page before a new vault, with what its service offers. A service
   *  with several accounts first asks for an invitation. */
  const sees = () => {
    setOffer(null);
    void run(async () => {
      // An older service says nothing about accounts.
      const a = await readAccount().catch(() => null);
      setAccount(a);
      if (a?.hosted && a.state === "none") return void setStep("code");
      setStep("sees");
      const o = await core.call<Offer>("profiles");
      setOffer(o);
      // What was chosen before may not fit a storage that came since.
      const fits = o.choices.some((c) => c.fits && c.id === deployed());
      if (!fits) setAgreed(false);
      setDeployed(fits ? deployed() : (o.suggested ?? ""));
    });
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
      const p = await core.call("pair", { label: how() === "now" ? `${label().trim()} (temporary)` : label().trim(), owner: how() === "own" });
      setPairing(p);
      setStep("join");
      clearInterval(poll);
      poll = window.setInterval(async () => {
        try {
          const r = await core.call("pairStatus");
          if (r.state === "pending") return;
          clearInterval(poll);
          if (r.firstSight) setFirstSight({ text: r.firstSight, head: r.head });
          if (r.state === "paired") await (how() === "now" ? enterForNow() : setStep("joinpass"));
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
          <Parting />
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
            <button class="btn" classList={{ primary: vaults() === 0}} disabled={busy() || !label().trim()} onClick={sees}>
              Create a new vault
            </button>
            <button class="btn" classList={{ primary: vaults() > 0 }} disabled={busy() || !label().trim()} onClick={() => setStep("how")}>
              Join an existing vault
            </button>
            <Show when={unlocked()}><button class="btn" onClick={() => setPhase("shares")}>Back to the shared folders</button></Show>
          </div>
          <div class="actions">
            <button class="btn quiet low" onClick={() => setStep("share")}>Somebody invited me to a shared folder</button>
            <button class="btn quiet low" onClick={() => setStep("kitonly")}>I have only my recovery kit</button>
          </div>
        </Card>
      </Match>
      <Match when={step() === "code"}>
        <Card title="An invitation for this service">
          <p>Your account has no storage here yet. The administrator of the service gives you a code, which works once. To join a shared folder you need none.</p>
          <form class="section" onSubmit={(e) => {
            e.preventDefault();
            void run(async () => {
              await acceptAccount(code());
              setCode("");
              sees();
            });
          }}>
            <Secret label="Code of the invitation" autocomplete="off" value={code()} onInput={setCode} autofocus />
            <Failure text={error()} />
            <div class="actions">
              <button class="btn primary" disabled={busy() || !code().trim()}>{busy() ? "Asking…" : "Continue"}</button>
              <button type="button" class="btn" onClick={() => (setError(""), setStep("choose"))}>Back</button>
            </div>
          </form>
          <Show when={account()?.administrator}><p class="dim">You are an administrator of this service. <a href="/console">Open the console</a></p></Show>
        </Card>
      </Match>
      <Match when={step() === "share"}>
        <FirstJoin onBack={() => setStep("choose")} />
      </Match>
      <Match when={step() === "kitonly"}>
        <KitOnly onBack={() => setStep("choose")} />
      </Match>
      <Match when={step() === "how"}>
        <Card title="Join your vault">
          <div class="ways" role="radiogroup" aria-label="How this browser joins">
            <For each={HOWS}>
              {([id, name, text]) => (
                <label class="check">
                  <input type="radio" name="how" checked={how() === id} onChange={() => setHow(id)} />
                  <span>{name}<br /><span class="dim">{text}</span></span>
                </label>
              )}
            </For>
          </div>
          <Failure text={error()} />
          <div class="actions">
            <button class="btn primary" disabled={busy()} onClick={() => void join()}>{busy() ? "Asking…" : "Show the code"}</button>
            <button class="btn" onClick={() => (setError(""), setStep("choose"))}>Back</button>
          </div>
        </Card>
      </Match>
      <Match when={step() === "sees"}>
        <Card title="What this server sees" step={1} of={4}>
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
          <Failure text={error()} />
          <Show when={error()}><div><button class="btn" disabled={busy()} onClick={sees}>Try again</button></div></Show>
          <Show when={offer()}>
            {(o) => <DeploymentChoice offer={o()} chosen={deployed()} agreed={agreed()} onChoose={(id) => { setDeployed(id); setAgreed(false); }} onAgree={setAgreed} />}
          </Show>
          <Show when={offer() && account()?.hosted && account()?.storageOffered}>
            <div><button class="btn" onClick={() => setNaming(true)}>{account()!.storage ? "Change your own storage" : "Use a storage of your own"}</button></div>
          </Show>
          <Show when={naming()}>
            <StorageDialog now={account()!.storage} onClose={() => setNaming(false)} onDone={() => { setNaming(false); sees(); }} />
          </Show>
          <div class="actions">
            <button class="btn primary" disabled={!agreed()} onClick={() => setStep("pass")}>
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
              // Until they are kept, the only keys of the new vault are in this page.
              const { pending } = await hold(async () => {
                const made = await core.call("createVault", { label: label().trim(), ...(deployed() ? { profile: deployed(), agree: agreed() } : {}) });
                await keepDevice(p);
                return made;
              });
              if (pending) await untilStored();
              // The vault works without a name; Settings can give it later.
              if (name().trim()) await change("nameVault", { name: name().trim() }).catch(() => {});
              // So does the choice: until it is kept, the storage page asks for it.
              if (deployed()) await change("setProfile", { profile: deployed(), agree: agreed() }).catch(() => {});
              setStep("kit");
            }}
          >
            <label class="field">
              Name of the vault
              <input class="input" value={name()} onInput={(e) => setName(e.currentTarget.value)} />
            </label>
            <Show when={storing()}><p role="status">The vault is made, and its keys are safe in this browser. The service is still storing it; this page goes on by itself.</p></Show>
          </Passphrase>
        </Card>
      </Match>
      <Match when={step() === "kit"}>
        <Card title="Save the recovery kit" step={3} of={4}>
          <p>
            The kit is one text file. When all your devices are gone, it restores your files into a folder, through a small program, the recovery reader. Without it and
            without a device, nobody can restore your files, not the operator and not support. Whoever has it can read
            them, so keep it like a key.
          </p>
          <label class="check">
            <input type="checkbox" checked={protect()} onChange={(e) => setProtect(e.currentTarget.checked)} />
            <span>
              Protect the kit with a passphrase of its own. A forgotten kit passphrase makes the kit useless, so keep it
              apart from the kit. Where the files are stored stays readable without it.
            </span>
          </label>
          <Show when={protect()}>
            <Secret label="Kit passphrase, at least 8 characters" autocomplete="off" value={kitPass()} onInput={setKitPass} />
          </Show>
          <Failure text={error()} />
          <Show when={saved()}>
            <p role="status">Look in the downloads of this browser for <span class="mono file-name">{saved()}</span>. Move it to a safe place, then go on; the next step opens it from there.</p>
            <ReaderOffer />
          </Show>
          <div class="actions">
            <button
              class="btn"
              classList={{ primary: !saved() }}
              disabled={busy() || (protect() && kitPass().length < 8)}
              onClick={() =>
                void run(async () => {
                  const k = await core.call("exportKit", protect() ? { passphrase: kitPass() } : {});
                  const v = await core.call("vault");
                  const file = `drive-recovery-kit-${v.vaultId.slice(0, 8)}.txt`;
                  save(file, k.text);
                  await keepMark();
                  setSaved(file);
                })
              }
            >
              {busy() ? "Preparing…" : saved() ? "Save it again" : "Save the kit"}
            </button>
            <button class="btn" classList={{ primary: !!saved() }} disabled={busy() || !saved()} onClick={() => (setError(""), setStep("test"))}>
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
            Choose the kit from where you saved it. This browser then restores a small test file with it, through the
            service. Keep a second copy of the kit somewhere else.
          </p>
          <Failure text={error()} />
          <div class="actions">
            <KitFile label="Choose the saved kit" busy="Restoring a test file…" primary known={protect() ? kitPass() : undefined} onError={setError}
              use={async (kit, passphrase) => {
                const r = await made(() => core.call<{ note: string }>("verifyKit", { kit, ...(passphrase ? { passphrase } : {}) }), true);
                await enter();
                say(r!.note);
              }} />
            <button class="btn" onClick={() => setStep("kit")}>
              Back
            </button>
            <button class="btn quiet" onClick={() => void enter()}>
              Test it later
            </button>
          </div>
        </Card>
      </Match>
      <Match when={step() === "join"}>
        <Card title="Join your vault">
          <Show
            when={pairing()}
            fallback={<Failure text={error()} />}
          >
            <p>On a device that owns the vault, open Devices and enter this code there.</p>
            <div class="code" aria-label="Pairing code">
              {pairing()!.fingerprint}
            </div>
            <p class="dim">
              The code proves that the service did not put another key in between, so copy it only from this screen.
            </p>
            <Show when={how() === "own"}>
              <p class="dim">Choose there to make it an owner device. Without that choice it joins as a device that owns nothing.</p>
            </Show>
            <Show when={how() === "now"}>
              <p class="dim">When the tab closes, this browser has kept nothing. Remove it in Devices afterwards.</p>
            </Show>
            <p class="waiting-for" role="status">Waiting for the owner device. The request ends {when(pairing()!.expiresAt * 1000)}.</p>
            <Failure text={error()} />
          </Show>
          <div class="actions">
            <Show when={pairing()} fallback={<button class="btn primary" onClick={() => void join()}>Ask again</button>}>
              <button class="btn primary" onClick={() => void copyCode()}>{copied() ? "Copied" : "Copy the code"}</button>
            </Show>
            <button class="btn" onClick={() => (clearInterval(poll), setPairing(null), setError(""), setStep("how"))}>Cancel</button>
          </div>
        </Card>
      </Match>
      <Match when={step() === "joinpass"}>
        <Card title="Protect this device">
          <Holding />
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
  const [kitOnly, setKitOnly] = createSignal(false);
  const [label, setLabel] = createSignal("");
  const [typed, setTyped] = createSignal("");
  void device.get().then((d) => setLabel(d?.label ?? ""));
  return (
    <Show when={!kitOnly()} fallback={<KitOnly onBack={() => setKitOnly(false)} />}>
    <Card title="Unlock">
      <Parting />
      <form
        class="section"
        onSubmit={async (e) => {
          e.preventDefault();
          if (!pass()) return void setError("Type the passphrase.");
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
        <Secret label={`Unlock passphrase${label() ? ` for ${label()}` : ""}`} autocomplete="current-password" value={pass()} onInput={setPass} error={error()} autofocus />
        <div class="actions">
          <button class="btn primary" disabled={busy()}>
            {busy() ? "Unlocking…" : "Unlock"}
          </button>
          <Show when={!forget()}>
            <button type="button" class="btn quiet" onClick={() => setForget(true)}>
              I forgot the passphrase
            </button>
          </Show>
        </div>
      </form>
      <Show when={forget()}>
        <p>
          Nobody can replace it. With another device, remove this one from the browser and join again. Without one, the
          recovery kit restores your files. Without both, keep this browser: the files are lost if you do not remember.
        </p>
        <div><button class="btn" onClick={() => setKitOnly(true)}>I have only my recovery kit</button></div>
        <Show when={!label()}><p>This browser has only shared folders. Removing it deletes their keys here; you join them again from it afterwards.</p></Show>
        <label class="field">
          <span>Type <b>{label() || "remove"}</b> to remove it</span>
          <input class="input" autocomplete="off" spellcheck={false} value={typed()} onInput={(e) => setTyped(e.currentTarget.value)} />
        </label>
        <div class="actions">
          <button class="btn" onClick={() => setForget(false)}>Keep it</button>
          <button class="btn danger" disabled={typed().trim() !== (label().trim() || "remove")} onClick={() => void forgetBrowser()}>Remove this device from the browser</button>
        </div>
      </Show>
    </Card>
    </Show>
  );
}

export function Launch() {
  return (
    <Switch>
      <Match when={phase() === "loading"}>
        <main class="gate" aria-busy="true">
          <Brand />
          <p class="dim" role="status">Opening…</p>
        </main>
      </Match>
      <Match when={phase() === "unreachable"}>
        <Card title="The service is unreachable">
          <p class="dim">No answer from {location.host}. Your files are not affected.</p>
          <div class="actions"><button class="btn primary" onClick={() => void start()}>Try again</button></div>
        </Card>
      </Match>
      <Match when={phase() === "updated"}>
        <Card title="The app was updated">
          <p class="dim">This page is from an earlier version whose files are gone. Your files and the keys in this browser are not affected.</p>
          <div class="actions"><button class="btn primary" onClick={() => location.reload()}>Reload</button></div>
        </Card>
      </Match>
      <Match when={phase() === "shares"}>
        <SharesPage />
      </Match>
      <Match when={phase() === "shut" || (SHARED && phase() === "signin")}>
        <Shut why={problem() || "The account session ended. Sign in again in the page of your own files."} />
      </Match>
      <Match when={phase() === "signin"}>
        <Card title="Sign in">
          <p>
            Private storage for your files. Only your own devices can read them; this server cannot.
          </p>
          <p class="dim">
            Signing in at {config ? new URL(config.issuer).host : "your identity provider"} identifies your account. It
            does not unlock your files.
          </p>
          <Parting />
          <Failure text={problem()} />
          <div class="actions"><button class="btn primary" onClick={() => void signIn()}>Sign in</button></div>
        </Card>
      </Match>
      <Match when={phase() === "signedin"}>
        <Card title="You are signed in">
          <p>Close this tab. The vault in the other tab goes on by itself.</p>
          <div class="actions"><button class="btn" onClick={() => void proceed()}>Open the vault here, too</button></div>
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
      <Match when={phase() === "decision"}>
        <Decide />
      </Match>
    </Switch>
  );
}
