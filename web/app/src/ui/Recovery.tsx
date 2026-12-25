// The recovery kit in Settings: its standing, the test of a saved file, new
// storage locations, and a new kit with a new key.

import { createMemo, createResource, createSignal, onCleanup, Show, type JSX } from "solid-js";
import { change, core, coverage, epoch, keepMark, kitKept, loadCoverage, made, offline, prepareKeys, say, setPhase, vault } from "./store";
import { KitFile } from "./Kit";
import { NO_READER, ReaderLink, readerOffered } from "./KitOnly";
import { Dialog, Secret, Setting, Standing, type Mark } from "./parts";
import { plain, save } from "./format";

interface Rotation { newest: number; covered: number; outstanding: number; step: "none" | "test" | "cover" | "replaced"; needsKit: boolean }

/** Where the files are, for the readable part of a kit. */
async function locations(): Promise<string[]> {
  await loadCoverage();
  const found = coverage()?.targets.map((t) => t.location) ?? [];
  if (!found.length) throw new Error("the service did not name its storage; try again");
  return found;
}

/** Makes a new recovery key and saves its kit. Nothing in the vault changes
 *  until the saved file was opened. */
function NewKit(p: { onClose: () => void; onDone: () => void }) {
  const [protect, setProtect] = createSignal(false);
  const [pass, setPass] = createSignal("");
  const [again, setAgain] = createSignal("");
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  return (
    <Dialog title="Replace the recovery kit" onClose={p.onClose}>
      <form class="section" onSubmit={async (e) => {
        e.preventDefault();
        if (protect() && pass() !== again()) return void setError("The two entries differ.");
        setBusy(true);
        setError("");
        try {
          const kit = await core.call("beginRecoveryKey", { locations: await locations(), ...(protect() ? { passphrase: pass() } : {}) });
          // The new key is in this browser before its file is anywhere.
          await keepMark();
          save(`drive-recovery-kit-${vault()!.vaultId.slice(0, 8)}-key-${kit.epoch}.txt`, kit.text);
          p.onDone();
          p.onClose();
        } catch (x) {
          setError(plain(x));
        }
        setBusy(false);
      }}>
        <p>Use this when the kit was lost, never saved, or seen by somebody. It makes a new recovery key and saves its kit in a new file.</p>
        <p>Then you open the saved file once, and this browser covers the history with the new key. Until you open it, nothing in the vault changes.</p>
        <label class="check">
          <input type="checkbox" checked={protect()} onChange={(e) => setProtect(e.currentTarget.checked)} />
          <span>Protect the kit with a passphrase of its own. If you forget it, the kit is useless.</span>
        </label>
        <Show when={protect()}>
          <Secret label="Kit passphrase, at least 8 characters" autocomplete="off" value={pass()} onInput={setPass} />
          <Secret label="Repeat it" autocomplete="off" value={again()} onInput={setAgain} />
        </Show>
        <p class="dim">Copies of the old kit keep opening what they covered until now, and nothing that comes after.</p>
        <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
        <footer>
          <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
          <button class="btn primary" disabled={busy() || (protect() && pass().length < 8)}>{busy() ? "Making the kit…" : "Save the new kit"}</button>
        </footer>
      </form>
    </Dialog>
  );
}

export function Recovery() {
  const [error, setError] = createSignal("");
  const [note, setNote] = createSignal("");
  const [making, setMaking] = createSignal(false);
  const [covering, setCovering] = createSignal<{ covered: number; outstanding: number } | null>(null);
  const [rotation, { refetch }] = createResource(epoch, () => core.call<Rotation>("recoveryKey").catch(() => null));
  let open = true;
  onCleanup(() => (open = false));
  const state = () => vault()!.recovery;
  const saved = () => state() !== "created";
  const alone = () => vault()?.recoveryRead === "independent";
  const step = () => (covering() ? "cover" : (rotation.latest?.step ?? "none"));

  const test = async (kit: string, passphrase?: string) => {
    setNote("");
    await made(() => core.call("verifyKit", { kit, ...(passphrase ? { passphrase } : {}) }), true);
    await change("refresh", {});
    setNote("This file passed the test.");
  };
  const renew = async (kit: string, passphrase?: string) => {
    setNote("");
    const k = await core.call("refreshKit", { kit, ...(passphrase ? { passphrase } : {}) });
    save(`drive-recovery-kit-${vault()!.vaultId.slice(0, 8)}-renewed.txt`, k.kit);
    setNote("The new file was saved. Test it, then replace your copies with it.");
  };

  /** Covers the history a part at a time, so that the page stays free, and
   *  retires the old key when nothing is left. */
  const cover = async (kit?: string, passphrase?: string) => {
    if (covering()) return;
    setCovering({ covered: rotation.latest?.covered ?? 0, outstanding: rotation.latest?.outstanding ?? 0 });
    try {
      for (let left = 1; left && open; ) {
        const c = (await made(() => core.call<{ covered: number; outstanding: number }>("continueRecoveryKey", { limit: 50 }), true))!;
        await keepMark();
        setCovering(c);
        left = c.outstanding;
      }
      if (!open) return;
      await prepareKeys();
      await made(() => core.call("finishRecoveryKey", { ...(kit ? { kit } : {}), ...(passphrase ? { passphrase } : {}) }), true);
      await change("refresh", {});
      setNote("The new kit opens everything, and the old one nothing that comes from now on. Keep two copies of the new one.");
    } finally {
      setCovering(null);
      void refetch();
    }
  };
  const goOn = async (work: () => Promise<unknown>) => {
    setError("");
    try {
      await work();
    } catch (e) {
      // That another kit counts by now is said above the buttons.
      await refetch();
      if (step() !== "replaced") setError(plain(e));
    }
  };
  const openNew = async (kit: string, passphrase?: string) => {
    setNote("");
    await core.call("testRecoveryKey", { kit, ...(passphrase ? { passphrase } : {}) });
    await keepMark();
    await refetch();
    void goOn(() => cover(kit, passphrase));
  };
  const giveUp = () => goOn(async () => {
    await core.call("cancelRecoveryKey");
    await keepMark();
    await refetch();
    say("The vault keeps its present kit. The new file opens nothing; delete it.");
  });
  const forgetOurs = () => goOn(async () => {
    await core.call("cancelRecoveryKey");
    await keepMark();
    await refetch();
    say("Delete the kit file that was made here. It opens nothing.");
  });

  /** What the section leads with. Its buttons are drawn anew only when this
   *  changes, so that no reading takes them away under the pointer. */
  const lead = createMemo(() => (step() !== "none" ? step() : state() === "recovery-ready" ? "works" : `${saved() ? "saved" : "unsaved"}${kitKept() ? "-kept" : ""}`));
  const count = () => covering() ?? rotation.latest ?? { covered: 0, outstanding: 0 };
  const words = createMemo((): { mark: Mark; title: JSX.Element; text: JSX.Element; actions: JSX.Element } => {
    const now = lead();
    const had = now.startsWith("saved");
    if (now === "replaced") return {
      mark: "pending", title: "Another device with full access made a newer kit",
      text: "That kit counts now. The one that was made here opens nothing, so delete its file.",
      actions: <button class="btn primary" onClick={() => void forgetOurs()}>Forget the one made here</button>,
    };
    if (now === "test") return {
      mark: "pending", title: "The new kit was not opened yet",
      text: "Choose the file that was saved, from the place where you keep it. Until then the present kit stays the one that counts.",
      actions: <>
        <KitFile label="Open the new kit" busy="Opening it…" primary disabled={offline()} use={openNew} onError={setError} />
        <button class="btn" onClick={() => void giveUp()}>Give it up</button>
      </>,
    };
    if (now === "cover") return {
      mark: "pending", title: <>{covering() ? "The new kit takes over" : "The new kit does not cover everything yet"}</>,
      text: <>{count().covered} of {count().covered + count().outstanding} keys are covered. Until all are, the old kit stays in use.</>,
      actions: <Show when={!covering()}>
        <Show when={rotation.latest?.needsKit} fallback={<button class="btn primary" disabled={offline()} onClick={() => void goOn(cover)}>Go on</button>}>
          <KitFile label="Go on with the new kit" primary disabled={offline()} use={async (k, pw) => void goOn(() => cover(k, pw))} onError={setError} />
        </Show>
      </Show>,
    };
    if (now === "works") return {
      // Only a read of the storage without the service makes recovery ready.
      ...(alone() ? { mark: "filled" as const, title: "Recovery is ready" } : { mark: "hollow" as const, title: "The recovery kit is tested" }),
      text: <>{vault()!.recoveryNote} {alone() ? "" : "A desktop app with its own access to the storage can do that. "}Keep two copies of the kit in separate places.</>,
      actions: <KitFile label="Test a saved kit" busy="Restoring a test file…" disabled={offline()} use={test} onError={setError} />,
    };
    if (now.endsWith("-kept")) return {
      mark: "pending", title: had ? "The recovery kit is not tested" : "No recovery kit is saved",
      text: had ? "Nobody knows yet whether the saved kit can restore your files. Choose it to find out, or save it again." : "If you lose this browser and have no other device, the files are lost.",
      actions: <>
        <button class="btn" classList={{ primary: !had }} onClick={() => setPhase("kit")}>Save the kit</button>
        <KitFile label="Test a saved kit" busy="Restoring a test file…" primary={had} disabled={offline()} use={test} onError={setError} />
      </>,
    };
    return {
      mark: "pending", title: had ? "The recovery kit is not tested" : "No recovery kit is saved",
      text: "If you have the saved file, test it. If it is lost, make a new kit.",
      actions: <>
        <KitFile label="Test a saved kit" busy="Restoring a test file…" primary={had} disabled={offline()} use={test} onError={setError} />
        <button class="btn" classList={{ primary: !had }} disabled={offline()} onClick={() => setMaking(true)}>Make a kit</button>
      </>,
    };
  });
  const offered = readerOffered();
  const replaceable = () => step() === "none" && (state() === "recovery-ready" || kitKept());
  return (
    <section class="section" aria-label="Recovery">
      <Standing flag="recoverable" mark={words().mark} title={words().title} actions={words().actions}>{words().text}</Standing>
      <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
      <p role="status" class="note">{note()}</p>
      <ul class="table">
        <Show when={step() === "none"}>
          <Setting title="Renew a saved kit" text="After the storage moved. The new file has the same key and the present places; the old one keeps working.">
            <KitFile label="Renew" busy="Making the new file…" disabled={offline()} use={renew} onError={setError} />
          </Setting>
        </Show>
        <Show when={replaceable()}>
          <Setting title="Replace a lost kit" text="When it was lost or somebody saw it. It gets a new key, and the old kit opens nothing that comes after.">
            {/* The row has its place before the core answers: nothing moves under a pointer. */}
            <button class="btn" disabled={offline() || !rotation.latest} onClick={() => setMaking(true)}>Replace</button>
          </Setting>
        </Show>
        <Setting title="Recovery reader" text={`The program that restores the files with the kit, without this service. ${offered() === false ? NO_READER : "Keep it beside the kit."}`}>
          <Show when={offered()}><ReaderLink /></Show>
        </Setting>
      </ul>
      <Show when={making()}><NewKit onClose={() => setMaking(false)} onDone={() => void refetch()} /></Show>
    </section>
  );
}
