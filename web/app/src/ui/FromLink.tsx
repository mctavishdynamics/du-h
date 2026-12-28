// A link that the server downloads into the vault, a ZIP file of the vault that
// it unzips, and the rows of both among the transfers.

import { createSignal, onCleanup, Show } from "solid-js";
import type { Fetch, Found } from "../core/types";
import { FolderPicker } from "./FolderPicker";
import { plain, plural, size } from "./format";
import { Dialog, Icon, IconButton } from "./parts";
import { attempt, core, fetches, loadFetches, look as folderOf, say, setFetches, title, vault } from "./store";

const LEFT_OUT: Record<string, string> = {
  names: "with a name or a place that is not safe", links: "that are links and not files", encrypted: "with a password",
  twice: "whose name is there twice", packed: "packed in a way that the server cannot read",
};

/** With `zip` it is about that file of the vault, and not about a link. */
export function FromLink(p: { folder: string; zip?: { id: string; name: string }; onClose(): void }) {
  const [link, setLink] = createSignal("");
  const [found, setFound] = createSignal<Found>();
  const [folder, setFolder] = createSignal(p.folder);
  const [into, setInto] = createSignal("");
  const [name, setName] = createSignal<string>();
  const [unzip, setUnzip] = createSignal(true);
  const [busy, setBusy] = createSignal(false);
  const [choosing, setChoosing] = createSignal(false);
  const [error, setError] = createSignal("");
  const zip = () => (unzip() ? found()?.zip : null);
  const called = () => name() ?? zip()?.name ?? found()?.name ?? "";
  const stop = new AbortController();
  onCleanup(() => stop.abort());
  const named = (id: string) => {
    setFolder(id);
    setInto(id === vault()?.root ? title() : "");
    if (id !== vault()?.root) void folderOf(id).then((f) => folder() === id && setInto(f?.path.at(-1)?.name ?? ""), () => {});
  };
  named(p.folder);
  const work = async (f: () => Promise<void>) => {
    if (busy()) return;
    setBusy(true);
    setError("");
    try {
      await f();
    } catch (e) {
      if (!stop.signal.aborted) setError(plain(e));
    } finally {
      setBusy(false);
    }
  };
  const look = () => work(async () => void setFound(await core.fetchLook(p.zip ? { item: p.zip.id } : { url: link().trim() }, stop.signal)));
  const start = () => work(async () => {
    await core.fetchStart(found()!.look, folder(), called().trim(), !!zip());
    void loadFetches();
    say(`The server ${p.zip ? "unzips" : "downloads"} ${called()}. You can close this page meanwhile.`);
    p.onClose();
  });
  const left = () => Object.entries(found()!.zip!.leftOut).filter(([, n]) => n).map(([k, n]) => `${n} ${LEFT_OUT[k] ?? ""}`).join(", ");
  return (
    <Show when={!choosing()} fallback={
      <FolderPicker title="Where to save it?" button="Save here" exclude={[]} onClose={() => setChoosing(false)} onPick={(id) => (named(id), setChoosing(false))} />
    }>
      <Dialog title={p.zip ? "Unzip on the server" : "Download from a link"} onClose={p.onClose} footer={
        <Show when={found()} fallback={
          <>
            <button class="btn" onClick={p.onClose}>Cancel</button>
            <button class="btn primary" disabled={(!p.zip && !link().trim()) || busy()} onClick={() => void look()}>{busy() ? "Looking…" : p.zip ? "Let the server read it" : "Look at the link"}</button>
          </>
        }>
          <button class="btn" onClick={() => (setFound(undefined), setName(undefined), setUnzip(true), setError(""))}>Back</button>
          <button class="btn primary" disabled={!called().trim() || busy()} onClick={() => void start()}>{busy() ? "Starting…" : p.zip ? "Unzip" : zip() ? "Download and unzip" : "Download"}</button>
        </Show>
      }>
        <Show when={found()} fallback={
          <Show when={!p.zip} fallback={
            <>
              <p>The server unzips <b>{p.zip!.name}</b> into a new folder, and encrypts each file. The ZIP file stays. This device can be off meanwhile.</p>
              <p>For that the server gets the key of this one file, and no other key. It forgets the key when it is done.</p>
              <p class="small dim">Whoever controls the server can read this ZIP file and what is in it meanwhile, and could copy its key. A copied key goes on opening this version of this file, and nothing else.</p>
            </>
          }>
            <label class="field">
              Link to a file
              <input class="input" type="url" inputmode="url" autocomplete="off" spellcheck={false} placeholder="https://" value={link()} disabled={busy()} autofocus
                onInput={(e) => (setLink(e.currentTarget.value), setError(""))} onKeyDown={(e) => e.key === "Enter" && link().trim() && (e.preventDefault(), void look())} />
            </label>
            <p>The server downloads the file and encrypts it as it comes. This device can be off meanwhile.</p>
            <p class="small dim">Whoever controls the server can see the link, and the file while it passes through. What is stored is encrypted, and the server keeps no key to it. The website sees the address of the server and not yours.</p>
          </Show>
        }>
          {(f) => (
            <>
              <Show when={f().page}><p class="stalled">This link leads to a web page and not to a file. The link behind the download button of the page may be the right one.</p></Show>
              <Show when={f().zip}>
                {(z) => (
                  <div class="field">
                    <Show when={!p.zip}>
                      <div class="seg words" role="group" aria-label="What to do with the ZIP file">
                        <button aria-pressed={unzip()} onClick={() => setUnzip(true)}>Unzip it</button>
                        <button aria-pressed={!unzip()} onClick={() => setUnzip(false)}>Keep the ZIP file</button>
                      </div>
                    </Show>
                    <span class="small dim">{unzip()
                      ? `${plural(z().files, "file")}, ${size(z().size)}, in a new folder. ${p.zip ? "The ZIP file stays." : "The ZIP file itself is not kept."}`
                      : `It holds ${plural(z().files, "file")}, ${size(z().size)} unzipped.`}</span>
                    <Show when={unzip() && z().leftOutAll}><span class="small stalled">Left out: {left()}.</span></Show>
                  </div>
                )}
              </Show>
              <Show when={f().closed}><p class="stalled">This ZIP file cannot be unzipped on the way. {f().closed}</p></Show>
              <label class="field">
                {zip() ? "Name of the new folder" : "Name"}
                <input class="input" value={called()} spellcheck={false} onInput={(e) => setName(e.currentTarget.value)} />
              </label>
              <dl class="facts small">
                <Show when={!p.zip}>
                  <dt>Website</dt><dd>{f().site}</dd>
                  <dt>Download</dt><dd>{size(f().size)}</dd>
                </Show>
                <dt>Save in</dt><dd class="beside-it"><span class="cut">{into()}</span><button class="btn" onClick={() => setChoosing(true)}>Change</button></dd>
              </dl>
            </>
          )}
        </Show>
        <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
      </Dialog>
    </Show>
  );
}

const SAID: Record<Fetch["state"], string> = {
  waiting: "Waiting for its turn on the server", fetching: "The server downloads it", fetched: "Arrived, it is being saved",
  saving: "Another device is saving it", lost: "Interrupted, it starts again", failed: "Failed",
};

export const fetchTroubled = () => fetches.list.filter((f) => f.state === "failed" || f.stuck).length;
export const fetchMoves = () => fetches.list.filter((f) => f.state !== "failed" && !f.stuck);

export function FetchRow(p: { of: Fetch }) {
  const f = () => p.of;
  const bad = () => f().state === "failed" || f().stuck;
  const called = () => f().name ?? "A download of the server";
  const [busy, setBusy] = createSignal(false);
  const act = async (t: "fetchAgain" | "fetchEnd") => {
    setBusy(true);
    await attempt(async () => {
      await core.fetchDo(t, f().id);
      const id = f().id;
      if (t === "fetchEnd") setFetches("list", (l) => l.filter((x) => x.id !== id));
      await loadFetches();
    });
    setBusy(false);
  };
  return (
    <li>
      <div class="job">
        <Icon name="link" />
        <div class="what">
          <span class="cut lead" title={f().url}>{called()}</span>
          <span class="small" classList={{ dim: !bad() && !f().trouble, failedText: bad(), stalled: !bad() && !!f().trouble }}>
            {f().state === "failed" ? `Failed: ${f().reason}` : f().trouble ?? `${f().stored && f().state === "fetching" ? "The server unzips it" : SAID[f().state]}${f().state === "fetching" && f().bytes ? `, ${size(f().bytes)} so far` : ""}`}
          </span>
          <Show when={f().stored}><span class="small dim">{plural(f().files, "file")} from a ZIP file of the vault</span></Show>
          <Show when={f().site}><span class="small dim">From {f().site}{f().unzip ? `, unzipped into ${plural(f().files, "file")}` : ""}</span></Show>
        </div>
        <Show when={!bad()} fallback={<span />}>
          <div class="progress" role="progressbar" aria-label={`Progress of ${called()}`} aria-valuemin="0" aria-valuemax="100" aria-valuenow={f().size ? Math.min(100, Math.round((100 * f().bytes) / f().size)) : 0}>
            <i style={{ transform: `scaleX(${f().size ? Math.min(1, f().bytes / f().size) : 0})` }} />
          </div>
        </Show>
        <span class="small dim right speed">{size(f().size)}</span>
        <div class="actions">
          <Show when={bad() && (f().url || f().stored)}><button class="btn" disabled={busy()} onClick={() => void act("fetchAgain")}>Try again</button></Show>
          <Show when={f().state !== "saving"}><IconButton icon="close" label={`${bad() ? "Dismiss" : "Cancel"} ${called()}`} disabled={busy()} onClick={() => void act("fetchEnd")} /></Show>
        </div>
      </div>
    </li>
  );
}
