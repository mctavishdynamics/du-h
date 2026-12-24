// The account at the service: its state, a storage of its own, everything that
// the service holds about it, and the closure. A deployment of one owner has
// only the data export.

import { createResource, createSignal, For, Show } from "solid-js";
import { Dialog, Secret, Setting, Standing } from "./parts";
import { core, epoch, offline, say, session, setEpoch, vault } from "./store";
import { plain, plural, save, size, when } from "./format";

export interface OwnStorage {
  targetId: string;
  kind: "bucket" | "mirror";
  endpoint: string;
  region: string;
  bucket: string;
  prefix: string;
  whole: boolean;
  lag: number;
  pendingBytes: number;
  failingSince: number | null;
  problem: string | null;
}
export interface Account {
  hosted: boolean;
  state: "none" | "active" | "suspended" | "closing";
  administrator: boolean;
  storageOffered: boolean;
  usedBytes: number;
  quotaBytes: number | null;
  closing: { since: number; after: number; by: "account" | "administrator" } | null;
  storage: OwnStorage | null;
  vaults: { vaultId: string; shared: boolean }[];
  losses: string[];
}

/** The names of the vaults that this browser knows; the service has none. */
const names = () => (vault() ? { [vault()!.vaultId]: vault()!.name || "of this browser" } : {});
const ask = (op: string, more: Record<string, unknown> = {}) => core.call<Account>(op, { names: names(), ...more });
export const readAccount = () => ask("account");
export const acceptAccount = (code: string) => ask("accountAccept", { code });

/** How far the storage of the account is, in one line. */
export function reaches(s: OwnStorage): string {
  if (s.problem) return `It fails since ${when((s.failingSince ?? 0) * 1000)}: ${s.problem}.${s.kind === "bucket" && s.whole ? " New changes wait for it." : ""}`;
  const left = s.lag || s.pendingBytes ? `${plural(s.lag, "revision")} and ${size(s.pendingBytes)} are still to be copied` : "It holds every saved change";
  if (s.kind === "mirror") return `A mirror. ${left}.`;
  return s.whole ? `A change counts as saved when it is there. ${left}.` : `It is filled now, and counts when it holds everything. ${left}.`;
}

/** Names a bucket of the person for the service. */
export function StorageDialog(p: { now: OwnStorage | null; onClose: () => void; onDone: (a: Account) => void }) {
  const [kind, setKind] = createSignal(p.now?.kind ?? "mirror");
  const [endpoint, setEndpoint] = createSignal(p.now?.endpoint ?? "https://");
  const [region, setRegion] = createSignal(p.now?.region ?? "");
  const [bucket, setBucket] = createSignal(p.now?.bucket ?? "");
  const [prefix, setPrefix] = createSignal(p.now?.prefix ?? "");
  const [access, setAccess] = createSignal("");
  const [secret, setSecret] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const same = () => !!p.now && endpoint().trim() === p.now.endpoint && bucket().trim() === p.now.bucket && region().trim() === p.now.region && prefix().trim() === p.now.prefix;
  const ready = () => bucket().trim() && region().trim() && ((access().trim() && secret()) || (same() && !access() && !secret()));
  const Field = (f: { label: string; value: string; set: (v: string) => void }) => (
    <label class="field">{f.label}
      <input class="input" value={f.value} autocomplete="off" spellcheck={false} autocapitalize="off" onInput={(e) => f.set(e.currentTarget.value)} />
    </label>
  );
  const WAYS = [
    ["mirror", "As a mirror", "The service copies there after each change. A change never waits for it."],
    ["bucket", "As the place that counts", "A change counts as saved only when it is there. While your storage is away, changes wait."],
  ] as const;
  return (
    <Dialog title="A storage of your own" onClose={p.onClose}>
      <form class="section" onSubmit={async (e) => {
        e.preventDefault();
        setBusy(true);
        setError("");
        try {
          const keys = access() ? { accessKey: access().trim(), secretKey: secret() } : {};
          p.onDone(await ask("accountStorage", { storage: { kind: kind(), endpoint: endpoint().trim(), region: region().trim(), bucket: bucket().trim(), prefix: prefix().trim(), ...keys } }));
        } catch (x) {
          setError(plain(x));
        }
        setBusy(false);
      }}>
        <p class="dim">
          An S3 bucket that belongs to you. It gets the encrypted files, and with your recovery kit you restore from it
          without this service. The service never deletes there: what you purge stays, encrypted, until you delete it.
        </p>
        <div role="radiogroup" aria-label="How the service uses it" class="ways">
          <For each={WAYS}>
            {([id, title, text]) => (
              <label class="check">
                <input type="radio" name="use" checked={kind() === id} onChange={() => setKind(id)} />
                <span>{title}<br /><span class="dim">{text}</span></span>
              </label>
            )}
          </For>
        </div>
        <Field label="Address of the provider" value={endpoint()} set={setEndpoint} />
        <Field label="Region" value={region()} set={setRegion} />
        <Field label="Bucket" value={bucket()} set={setBucket} />
        <Field label="Folder in it, if any" value={prefix()} set={setPrefix} />
        <p class="dim">
          Make credentials for the service that can read, write and list, and not delete. It keeps them sealed and never
          shows them again.{p.now ? " Without new ones it keeps those that it has." : ""}
        </p>
        <Secret label="Access key" autocomplete="off" value={access()} onInput={setAccess} />
        <Secret label="Secret key" autocomplete="off" value={secret()} onInput={setSecret} />
        <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
        <footer>
          <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
          <button class="btn primary" disabled={busy() || !ready()}>{busy() ? "Trying it…" : "Use this storage"}</button>
        </footer>
      </form>
    </Dialog>
  );
}

function CloseDialog(p: { account: Account; onClose: () => void; onDone: () => void }) {
  const [known, setKnown] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  return (
    <Dialog title="Close the account?" alert onClose={p.onClose} footer={
      <>
        <button class="btn" onClick={p.onClose}>Keep the account</button>
        <button class="btn danger" disabled={busy() || !known()} onClick={async () => {
          setBusy(true);
          setError("");
          try {
            await ask("accountClose", { vaults: p.account.vaults.map((v) => v.vaultId) });
            p.onDone();
          } catch (e) {
            setError(plain(e));
          }
          setBusy(false);
        }}>{busy() ? "Asking…" : "Close the account"}</button>
      </>
    }>
      <For each={p.account.losses}>{(l) => <p>{l}</p>}</For>
      <p>It happens after a waiting time, and the next page names the day. Until then you read, download and take the files along, store nothing new, and can take the closure back.</p>
      <label class="check">
        <input type="checkbox" checked={known()} onChange={(e) => setKnown(e.currentTarget.checked)} />
        <span>I know what is lost</span>
      </label>
      <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
    </Dialog>
  );
}

/** The records as the service writes them, as a file. */
async function records() {
  const { base, csrf } = session();
  const r = await fetch(`${base}/v1/account/records`, { headers: { "drive-csrf": csrf }, cache: "no-store" });
  if (!r.ok) throw new Error("the service did not give the records; try again");
  save("account.json", await r.text());
}

/** The account in the settings. */
export function AccountSetting() {
  const [now, { refetch }] = createResource(epoch, () => readAccount().catch(() => null));
  const [open, setOpen] = createSignal<"" | "storage" | "remove" | "close">("");
  const [error, setError] = createSignal("");
  const done = (text: string) => {
    setOpen("");
    say(text);
    setEpoch((n) => n + 1);
    void refetch();
  };
  const run = async (work: () => Promise<unknown>) => {
    setError("");
    try {
      await work();
    } catch (e) {
      setError(plain(e));
    }
  };
  return (
    <Show when={now.latest}>
      {(a) => (
        <section class="section">
          <h2>Account at the service</h2>
          <Show when={a().state === "suspended"}>
            <Standing flag="stored" mark="pending" title="The account is suspended">The administrator of the service did this. You read, download and take your files along as before. Nothing new is stored.</Standing>
          </Show>
          <Show when={a().closing}>
            {(c) => (
              <Standing flag="stored" mark="failed" title={`The account closes ${when(c().after * 1000)}`} actions={
                <button class="btn" disabled={offline()} onClick={() => void run(async () => { await ask("accountReopen"); done("The account stays."); })}>Take it back</button>
              }>Its vaults are deleted then. Until that day you read and take the files along, and store nothing new.</Standing>
            )}
          </Show>
          <ul class="table">
            <Show when={a().hosted}>
              <Setting title="Space of the account" text={`${size(a().usedBytes)}${a().quotaBytes === null ? "" : ` of ${size(a().quotaBytes!)}`} used by ${plural(a().vaults.length, "vault")}`} />
              <Show when={a().storageOffered || a().storage}>
                <Setting title="A storage of your own" text={a().storage ? `${a().storage!.bucket}${a().storage!.prefix ? `/${a().storage!.prefix}` : ""}. ${reaches(a().storage!)}` : "None. Recovery depends on the service alone until you give it one, or take the files along."}>
                  <button class="btn" disabled={offline()} onClick={() => setOpen("storage")}>{a().storage ? "Change it" : "Add it"}</button>
                  <Show when={a().storage}><button class="btn" disabled={offline()} onClick={() => setOpen("remove")}>Remove it</button></Show>
                </Setting>
              </Show>
            </Show>
            <Setting title="Take the files along" text="A browser cannot keep a folder of any size. With the desktop app, or the command drive account export, you write everything that the service holds into a folder, from which the recovery kit restores.">
              <button class="btn" disabled={offline()} onClick={() => void run(records)}>Save the account records</button>
            </Setting>
            <Show when={a().administrator}>
              <Setting title="Console" text="Accounts, storage and jobs of this service. It shows no files and no names."><a class="btn" href="/console">Open the console</a></Setting>
            </Show>
            <Show when={a().hosted && !a().closing && a().state !== "none"}>
              <Setting title="Close the account" text="Deletes its vaults after a waiting time.">
                <button class="btn danger" disabled={offline()} onClick={() => setOpen("close")}>Close it</button>
              </Setting>
            </Show>
          </ul>
          <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
          <Show when={open() === "storage"}>
            <StorageDialog now={a().storage} onClose={() => setOpen("")} onDone={() => done("The service uses your storage. Make a new kit file, so that the kit names it, and look at how the vault is deployed.")} />
          </Show>
          <Show when={open() === "remove"}>
            <Dialog title="Remove your storage?" alert onClose={() => setOpen("")} footer={
              <>
                <button class="btn" onClick={() => setOpen("")}>Keep it</button>
                <button class="btn danger" onClick={() => void run(async () => { await ask("accountStorageRemove"); done("The service forgot your storage. Make a new kit file."); })}>Remove it</button>
              </>
            }>
              <p>The service forgets its credentials and copies nothing more there. What is in it stays and gets older with each change. Then recovery depends on the service alone.</p>
            </Dialog>
          </Show>
          <Show when={open() === "close"}>
            <CloseDialog account={a()} onClose={() => setOpen("")} onDone={() => done("The closure is asked for. The settings show the day.")} />
          </Show>
        </section>
      )}
    </Show>
  );
}
