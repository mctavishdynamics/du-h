// For somebody who has the recovery kit and no device. The restore is the
// work of the recovery reader; this page checks the kit, which never leaves
// the browser, and gives the exact command.

import { createResource, createSignal, For, Show } from "solid-js";
import { core } from "./store";
import { KitFile } from "./Kit";
import { Card, Failure } from "./Launch";

const READER = "/download/recovery-reader.zip";

/** The download of the reader, where the service offers one. */
/** Whether this service offers the reader; undefined until that is known. */
export function readerOffered() {
  const [there] = createResource(async () => {
    try {
      const r = await fetch(READER, { method: "HEAD" });
      // A server without it answers with the page of the app.
      return r.ok && !(r.headers.get("content-type") ?? "").includes("html");
    } catch {
      return false;
    }
  });
  return there;
}
export const NO_READER = "This service does not offer it. Ask its operator for drive-recover.";
export const ReaderLink = (p: { primary?: boolean }) => (
  <a class="btn" classList={{ primary: p.primary }} href={READER} download="recovery-reader.zip">Download</a>
);
/** The offer in the step that saves the kit; nothing where there is none. */
export function ReaderOffer() {
  const offered = readerOffered();
  return (
    <Show when={offered()}>
      <p class="dim">Keep the <a href={READER} download="recovery-reader.zip">recovery reader</a> beside it, the program that restores the files (<a href={`${READER}.sha256`} download="recovery-reader.zip.sha256">checksum</a>).</p>
    </Show>
  );
}

interface Read { file: string; vault: string; created: string; commands: string[] }

/** What the readable part of a kit says. Only a plain call of the reader is
 *  taken for a command. */
export function readKit(file: string, text: string): Read {
  const head = text.slice(0, Math.max(0, text.indexOf("-----BEGIN")));
  const value = (name: string) => new RegExp(`^${name}:\\s*(.+)$`, "m").exec(head)?.[1].trim() ?? "";
  const own = /^[\w.-]+$/.test(file) ? file : "<this file>";
  const commands = head.split("\n").map((l) => l.trim())
    .filter((l) => /^drive-recover restore [\w\s:/.@<>=-]+$/.test(l))
    .map((l) => l.replace("<this file>", own));
  return { file, vault: value("Vault"), created: value("Created"), commands };
}

export function KitOnly(p: { onBack: () => void }) {
  const offered = readerOffered();
  const [kit, setKit] = createSignal<Read | null>(null);
  const [error, setError] = createSignal("");
  const [copied, setCopied] = createSignal("");
  const check = async (text: string, passphrase?: string, file = "") => {
    // Without storage the reader stops at the first thing after the kit.
    const r = await core.call("read", { kit: text, ...(passphrase ? { passphrase } : {}), objects: {} });
    const wrong = (r.findings as { finding: string; message: string }[]).find((f) => f.finding === "wrong-key");
    if (wrong) throw new Error(wrong.message);
    setKit(readKit(file, text));
  };
  const copy = (line: string) =>
    navigator.clipboard.writeText(line).then(() => setCopied(line), () => setError("This browser did not allow the copy. Select the command and copy it."));
  return (
    <Card title="I have only my recovery kit">
      <Show when={kit()} fallback={
        <p>Your files are not lost. The kit restores them into a folder without any of your devices, through a small program on a computer. Choose the kit to see how. It is only read here and never sent.</p>
      }>
        {(k) => (
          <>
            <p role="status">The kit is good. It restores the files of the vault <b class="mono file-name">{k().vault}</b>{k().created ? `, and was made on ${k().created}` : ""}.</p>
            <ol class="way">
              <li><span>Download the recovery reader and unpack it. Its guide, RESTORE.md, explains each step.</span><Show when={offered()} fallback={<Show when={offered() === false}><span class="dim">{NO_READER}</span></Show>}><ReaderLink primary /></Show></li>
              <li><span>Get the files of the vault: read-only access to its storage, or a copy of it on a disk. The operator of this service can give you either.</span></li>
              <li>
                <span>Run the reader in the folder of the kit. Put your own places where the marks are.</span>
                <For each={k().commands}>
                  {(line) => <div class="command"><code><For each={line.split(/(?= --)/)}>{(part) => <><span>{part.trimStart()}</span>{" "}</>}</For></code><button class="btn" onClick={() => void copy(line)}>{copied() === line ? "Copied" : "Copy"}</button></div>}
                </For>
              </li>
            </ol>
            <p class="dim">Afterwards you can create a new vault and upload the restored files.</p>
            <p class="dim">The desktop app brings a command that does more: <span class="mono">drive restore-recovered</span> restores into a folder as well, and <span class="mono">drive import-recovered</span> brings the old vault into a new one with the earlier versions of its files.</p>
          </>
        )}
      </Show>
      <Failure text={error()} />
      <div class="actions">
        <KitFile label={kit() ? "Choose another kit" : "Choose the kit"} busy="Checking the kit…" primary={!kit()} use={check} onError={setError} />
        <button class="btn" onClick={p.onBack}>Back</button>
      </div>
    </Card>
  );
}
