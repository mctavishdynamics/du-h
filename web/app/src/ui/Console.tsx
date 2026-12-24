// The console of the operator, at /console: what the service knows of its
// accounts, storage and jobs, and the changes that an administrator makes. It
// needs no vault and opens no key. The service checks the role for each
// request; a section that is refused shows nothing that it had before.

import { createResource, createSignal, For, Match, onMount, Show, Switch, type JSX, type ParentProps, type Resource } from "solid-js";
import * as auth from "../core/auth";
import { Refused } from "../core/fault";
import { Card } from "./Launch";
import { Dialog, Skeleton } from "./parts";
import { core } from "./store";
import { plain, plural, size, when } from "./format";

export const CONSOLE = location.pathname === "/console";

type Row = Record<string, any>;
let csrf = "";

async function ask(method: string, path: string, body?: unknown): Promise<any> {
  const r = await fetch(`/v1/admin/${path}`, {
    method, cache: "no-store",
    headers: { "drive-csrf": csrf, ...(body === undefined ? {} : { "content-type": "application/json" }) },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const said = await r.json().catch(() => ({}));
  if (!r.ok) throw new Refused(r.status, said.code ?? "http", said.title ?? `the service answered ${r.status}`);
  return said;
}

/** An identifier, short on the page and whole for a copy. */
const Id = (p: { of: string | null | undefined }) => <Show when={p.of} fallback="-"><span class="mono" title={p.of!}>{/^[0-9a-f]{32}$/.test(p.of!) ? p.of!.slice(0, 12) : p.of}</span></Show>;
const at = (seconds: number | null | undefined) => (seconds ? when(seconds * 1000) : "-");

type Column = [title: string, show: (r: Row) => JSX.Element];
function Rows(p: { label: string; rows: Row[]; columns: Column[]; none: string }) {
  return (
    <Show when={p.rows.length} fallback={<p class="dim">{p.none}</p>}>
      <div class="grid" role="region" aria-label={p.label} tabIndex={0}>
        <table>
          <thead><tr><For each={p.columns}>{([t]) => <th scope="col">{t}</th>}</For></tr></thead>
          <tbody><For each={p.rows}>{(r) => <tr><For each={p.columns}>{([, show]) => <td>{show(r)}</td>}</For></tr>}</For></tbody>
        </table>
      </div>
    </Show>
  );
}

/** A section with states of its own: one that fails says nothing about the
 *  others. */
function Section(p: ParentProps<{ title: string; of: Resource<any>; retry: () => void }>) {
  const denied = () => p.of.error instanceof Refused && ["administratorRequired", "unauthorized"].includes(p.of.error.code);
  return (
    <section class="section" aria-label={p.title}>
      <h2>{p.title}</h2>
      <Switch fallback={<Skeleton rows={2} />}>
        <Match when={denied()}><p class="error" role="alert">{(p.of.error as Refused).code === "unauthorized" ? "The sign-in ended. Load the page again." : "This account does not have the administrator role."}</p></Match>
        <Match when={p.of.error}>
          <p class="error" role="alert">This section could not be read: {plain(p.of.error)}</p>
          <div><button class="btn" onClick={() => p.retry()}>Try again</button></div>
        </Match>
        <Match when={p.of.state === "ready" || p.of.state === "refreshing"}>{p.children}</Match>
      </Switch>
    </section>
  );
}

/** A question before a change, which says what it does to the account. */
interface Question { title: string; text: string[]; button: string; danger?: boolean; quota?: number | null; go: (quota: number | null) => Promise<string | void> }
const GIB = 1024 ** 3;

function Ask(p: { q: Question; onClose: () => void; onDone: () => void }) {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [code, setCode] = createSignal("");
  const [quota, setQuota] = createSignal(p.q.quota ? String(p.q.quota / GIB) : "");
  const bytes = () => (quota().trim() === "" ? null : Math.round(Number(quota().replace(",", ".")) * GIB));
  const wrong = () => p.q.quota !== undefined && bytes() !== null && !(bytes()! > 0);
  return (
    <Show when={!code()} fallback={
      <Dialog title="Give this code to the person" onClose={p.onClose} footer={<button class="btn primary" onClick={p.onClose}>Done</button>}>
        <p>It is shown only now, works once, and is a secret: send it outside this service. The service keeps only a digest of it.</p>
        <p class="mono file-name" data-code>{code()}</p>
        <div><button class="btn" onClick={() => void navigator.clipboard.writeText(code()).catch(() => setError("This browser did not allow the copy. Select the code and copy it."))}>Copy the code</button></div>
        <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
      </Dialog>
    }>
      <Dialog title={p.q.title} alert={p.q.danger} onClose={p.onClose} footer={
        <>
          <button class="btn" onClick={p.onClose}>Cancel</button>
          <button class="btn" classList={{ danger: p.q.danger, primary: !p.q.danger }} disabled={busy() || wrong()} onClick={async () => {
            setBusy(true);
            setError("");
            try {
              const made = await p.q.go(bytes());
              p.onDone();
              if (made) setCode(made);
              else p.onClose();
            } catch (e) {
              setError(plain(e));
            }
            setBusy(false);
          }}>{busy() ? "Working…" : p.q.button}</button>
        </>
      }>
        <For each={p.q.text}>{(t) => <p>{t}</p>}</For>
        <Show when={p.q.quota !== undefined}>
          <label class="field">Quota in GiB; empty for that of the configuration
            <input class="input" inputmode="decimal" value={quota()} onInput={(e) => setQuota(e.currentTarget.value)} />
          </label>
        </Show>
        <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
      </Dialog>
    </Show>
  );
}

const change = (a: Row, action: string, body: unknown = {}) => ask("POST", `accounts/${a.accountId}/${action}`, body);
const NAMES: Record<string, string> = {
  invite: "invited an account", withdraw: "withdrew an invitation", accept: "accepted an invitation", suspend: "suspended", resume: "lifted the suspension of",
  close: "asked to close", reopen: "took back the closure of", quota: "set the quota of", closed: "gave up the vaults of", setStorage: "named a storage for", removeStorage: "removed the storage of",
  addAdministrator: "gave the administrator role", removeAdministrator: "took the administrator role away",
};

function Sections() {
  const read = (name: string) => createResource(() => ask("GET", name));
  const [accounts, { refetch: a }] = read("accounts");
  const [storage, { refetch: s }] = read("storage");
  const [backups, { refetch: b }] = read("backups");
  const [workers, { refetch: w }] = read("workers");
  const [recovery, { refetch: r }] = read("recovery");
  const [maintenance, { refetch: m }] = read("maintenance");
  const [diagnostics, { refetch: d }] = read("diagnostics");
  const [audit, { refetch: l }] = read("audit");
  const [question, setQuestion] = createSignal<Question | null>(null);
  const all = () => void [a, s, b, w, r, m, d, l].forEach((f) => f());
  const invite = (): Question => ({
    title: "Invite an account", button: "Make the code", quota: null,
    text: [`The code gives one account storage at this service. It can be used for ${plural(accounts()?.invitationDays ?? 7, "day")}. It gives no access to any file.`],
    go: async (quotaBytes) => {
      const made = await core.call<{ code: string; secretDigest: string }>("accountCode");
      await ask("POST", "invitations", { secretDigest: made.secretDigest, ...(quotaBytes === null ? {} : { quotaBytes }) });
      return made.code;
    },
  });
  const actions = (x: Row) => (
    <span class="actions">
      <button class="btn" onClick={() => setQuestion({ title: "Set the quota", button: "Set it", quota: x.ownQuotaBytes, text: [`${x.subject} uses ${size(x.usedBytes)}. A quota below that deletes nothing, and nothing new is stored.`], go: async (q) => void (await change(x, "quota", { quotaBytes: q })) })}>Quota</button>
      <Show when={x.suspended} fallback={
        <button class="btn" onClick={() => setQuestion({ title: "Suspend the account?", button: "Suspend it", danger: true, text: [`${x.subject} stores nothing new, and neither do the people in its shared folders.`, "It keeps reading, downloading, exporting and removing devices. Nothing is deleted, and you can lift it."], go: async () => void (await change(x, "suspend")) })}>Suspend</button>
      }>
        <button class="btn" onClick={() => setQuestion({ title: "Lift the suspension?", button: "Lift it", text: [`${x.subject} stores as before.`], go: async () => void (await change(x, "resume")) })}>Lift the suspension</button>
      </Show>
      <Show when={x.state === "closing"} fallback={
        <button class="btn danger" onClick={() => setQuestion({
          title: "Close the account?", button: "Close it", danger: true,
          text: [
            `${plural(x.vaults.length, "vault")} of ${x.subject} with ${size(x.usedBytes)} ${x.vaults.length === 1 ? "is" : "are"} deleted for good after ${plural(accounts()?.closureDays ?? 30, "day")}.${x.people ? ` ${plural(x.people, "other person loses", "other people lose")} access to its shared folders.` : ""}`,
            "Until then the account reads and exports, and you can take it back. A storage of the customer keeps what is in it.",
          ],
          go: async () => void (await change(x, "close", { vaults: x.vaults })),
        })}>Close</button>
      }>
        <button class="btn" onClick={() => setQuestion({ title: "Take the closure back?", button: "Take it back", text: [`The account of ${x.subject} is as before.`], go: async () => void (await change(x, "reopen")) })}>Take the closure back</button>
      </Show>
    </span>
  );
  return (
    <>
      <div class="bar">
        <h1 class="grow">Console</h1>
        <button class="btn" onClick={all}>Refresh</button>
        <a class="btn" href="/">To the vault</a>
      </div>
      <div class="content"><div class="page console">
        <Section title="Accounts and quotas" of={accounts} retry={() => void a()}>
          <div><button class="btn primary" onClick={() => setQuestion(invite())}>Invite an account</button></div>
          <Rows label="Accounts" rows={accounts()?.accounts ?? []} none="There is no account yet." columns={[
            ["Account", (x) => <Id of={x.accountId} />],
            ["Subject", (x) => x.subject],
            ["State", (x) => (x.state === "closing" ? `closes ${at(x.closeAfter)}` : x.state)],
            ["Vaults", (x) => x.vaults.length],
            ["Used", (x) => `${size(x.usedBytes)}${x.ownQuotaBytes ?? accounts()?.quotaBytes ? ` of ${size(x.ownQuotaBytes ?? accounts()?.quotaBytes)}` : ""}`],
            ["Changes", actions],
          ]} />
          <h3>Open invitations</h3>
          <Rows label="Open invitations" rows={accounts()?.invitations ?? []} none="No invitation is open." columns={[
            ["Invitation", (x) => <Id of={x.invitationId} />],
            ["Until", (x) => at(x.expiresAt)],
            ["Quota", (x) => (x.quotaBytes ? size(x.quotaBytes) : "as configured")],
            ["Changes", (x) => <button class="btn" onClick={() => setQuestion({ title: "Withdraw the invitation?", button: "Withdraw it", text: ["Its code then opens nothing."], go: async () => void (await ask("POST", `invitations/${x.invitationId}/withdraw`, {})) })}>Withdraw</button>],
          ]} />
          <h3>Administrators</h3>
          <Rows label="Administrators" rows={accounts()?.administrators ?? []} none="Nobody has the role." columns={[
            ["Subject", (x) => x.subject],
            ["Given by", (x) => (x.from === "configuration" ? "the configuration" : "a command on the server")],
          ]} />
        </Section>
        <Section title="Storage" of={storage} retry={() => void s()}>
          <Rows label="Storage" rows={storage()?.targets ?? []} none="The service has no storage." columns={[
            ["Storage", (x) => x.targetId], ["Role", (x) => x.role], ["State", (x) => x.state],
            ["Answers", (x) => (x.failingSince ? <span class="failedText">not since {at(x.failingSince)}</span> : at(x.answeredAt))],
            ["Stored", (x) => `${size(x.storedBytes)} in ${plural(x.objects, "object")}`],
            ["Free", (x) => (x.totalBytes ? `${size(x.freeBytes)} of ${size(x.totalBytes)}` : "-")],
            ["Last whole check", (x) => <span classList={{ failedText: x.lost > 0 }}>{at(x.checkedAt)}{x.lost ? `, ${plural(x.lost, "object")} lost` : ""}</span>],
          ]} />
        </Section>
        <Section title="Copies and backups" of={backups} retry={() => void b()}>
          <Rows label="Replicas" rows={backups()?.replicas ?? []} none="There is no replica: the service has one copy." columns={[
            ["Storage", (x) => x.targetId], ["Vaults", (x) => x.vaults], ["Behind", (x) => plural(x.lag, "revision")],
            ["Failing", (x) => <span classList={{ failedText: x.failing > 0 }}>{x.failing ? plural(x.failing, "vault") : "no"}</span>],
          ]} />
          <h3>Storages of customers</h3>
          <Rows label="Storages of customers" rows={backups()?.customers ?? []} none="No account named a storage of its own." columns={[
            ["Account", (x) => <Id of={x.accountId} />],
            ["Use", (x) => (x.kind === "mirror" ? "mirror" : x.whole ? "bucket" : "bucket, being filled")],
            ["Behind", (x) => `${plural(x.lag, "revision")}, ${size(x.pendingBytes)}`],
            ["Answers", (x) => (x.failingSince ? <span class="failedText">not since {at(x.failingSince)}{x.problem ? `: ${x.problem}` : ""}</span> : at(x.answeredAt))],
          ]} />
          <h3>Backup of the database</h3>
          <p classList={{ failedText: ["late", "off"].includes(backups()?.database?.state) || !!backups()?.database?.testProblem }}>
            {backups()?.database?.state ?? "not known"}{backups()?.database?.at ? `, last ${at(backups()?.database.at)}` : ""}{backups()?.database?.testProblem ? `; the last restore test failed: ${backups()?.database.testProblem}` : ""}
          </p>
        </Section>
        <Section title="Workers and jobs" of={workers} retry={() => void w()}>
          <Rows label="Queues" rows={workers()?.queues ?? []} none="There was no job yet." columns={[
            ["Vault", (x) => <Id of={x.vaultId} />], ["Waiting", (x) => x.open], ["Running", (x) => x.leased], ["Done", (x) => x.done], ["Failed", (x) => x.failed],
          ]} />
          <h3>Jobs that are not done</h3>
          <Rows label="Jobs" rows={workers()?.jobs ?? []} none="No job waits." columns={[
            ["Job", (x) => <Id of={x.jobId} />], ["Vault", (x) => <Id of={x.vaultId} />], ["State", (x) => x.state], ["Attempts", (x) => x.attempts],
            ["Device", (x) => <Id of={x.leaseHolder} />], ["Lease until", (x) => at(x.leaseUntil)],
          ]} />
          <h3>Headless workers</h3>
          <Rows label="Workers" rows={workers()?.workers ?? []} none="No headless worker reported." columns={[
            ["Vault", (x) => <Id of={x.vaultId} />], ["Device", (x) => <Id of={x.deviceId} />], ["Reported", (x) => at(x.reportedAt)],
          ]} />
        </Section>
        <Section title="Recovery coverage" of={recovery} retry={() => void r()}>
          <Rows label="Recovery" rows={recovery()?.vaults ?? []} none="There is no vault." columns={[
            ["Vault", (x) => <Id of={x.vaultId} />], ["Revision", (x) => x.head],
            ["Waiting to be exported", (x) => <span classList={{ failedText: (x.attempts ?? 0) > 3 }}>{x.pending}</span>],
            ["Confirmed by a device", (x) => (x.confirmedNumber ? `up to ${x.confirmedNumber}, ${x.ownStorage ? "own storage" : x.targetId}, ${at(x.confirmedAt)}` : "never")],
            ["Held", (x) => x.hold ?? "no"],
          ]} />
        </Section>
        <Section title="Maintenance" of={maintenance} retry={() => void m()}>
          <h3>Deletion plans</h3>
          <Rows label="Deletion plans" rows={maintenance()?.plans ?? []} none="There is no plan." columns={[
            ["Plan", (x) => <Id of={x.planId} />], ["Vault", (x) => <Id of={x.vaultId} />], ["State", (x) => x.stale ?? x.waiting ?? x.state],
            ["Objects", (x) => x.objects], ["Runs", (x) => at(x.executeAfter)], ["Ended", (x) => at(x.finishedAt)],
          ]} />
          <h3>Vaults on hold</h3>
          <Rows label="Vaults on hold" rows={maintenance()?.holds ?? []} none="No vault is on hold." columns={[
            ["Vault", (x) => <Id of={x.vaultId} />], ["Why", (x) => x.kind], ["Since", (x) => at(x.since)],
          ]} />
          <h3>Closed accounts</h3>
          <Rows label="Closed accounts" rows={maintenance()?.closures ?? []} none="No account was closed." columns={[
            ["Account", (x) => <Id of={x.accountId} />], ["Objects still to delete", (x) => x.waiting], ["Deleted", (x) => x.deleted],
          ]} />
        </Section>
        <Section title="Diagnostics" of={diagnostics} retry={() => void d()}>
          <p class="dim">Build {diagnostics()?.commit ?? "-"}, protocol {(diagnostics()?.versions ?? []).join(", ")}</p>
          <Show when={diagnostics()?.stalled?.length}><p class="failedText">These parts of the service stand still: {diagnostics()?.stalled.join(", ")}</p></Show>
          <h3>Requests since the start</h3>
          <p>{diagnostics()?.requests.good} answered, {diagnostics()?.requests.refused} refused, {diagnostics()?.requests.throttled} slowed down, <span classList={{ failedText: diagnostics()?.requests.failed > 0 }}>{diagnostics()?.requests.failed} failed</span></p>
          <h3>Transfers that did not end well</h3>
          <Rows label="Transfers" rows={diagnostics()?.transfers ?? []} none="None in the last 30 days." columns={[
            ["Session", (x) => <Id of={x.sessionId} />], ["Operation", (x) => <Id of={x.operationId} />], ["Vault", (x) => <Id of={x.vaultId} />], ["State", (x) => x.state], ["Last", (x) => at(x.lastActivity)],
          ]} />
        </Section>
        <Section title="Record of changes" of={audit} retry={() => void l()}>
          <Rows label="Record of changes" rows={audit()?.entries ?? []} none="Nothing was changed yet." columns={[
            ["When", (x) => at(x.at)],
            ["Who", (x) => (x.role === "command" ? "a command on the server" : x.role === "service" ? "the service" : <>{x.role === "administrator" ? "administrator " : "account "}<Id of={x.actor} /></>)],
            ["What", (x) => <>{NAMES[x.action] ?? x.action} <Show when={x.subject}><Id of={x.subject} /></Show></>],
          ]} />
        </Section>
      </div></div>
      <Show when={question()} keyed>{(q) => <Ask q={q} onClose={() => setQuestion(null)} onDone={() => { void a(); void l(); }} />}</Show>
    </>
  );
}

export function Console() {
  const [phase, setPhase] = createSignal<"loading" | "signin" | "open" | "away">("loading");
  const [why, setWhy] = createSignal("");
  document.title = "Console - Drive";
  const begin = async () => {
    try {
      setWhy(auth.failure());
      const s = await auth.session();
      csrf = s?.csrf ?? "";
      setPhase(s ? "open" : "signin");
    } catch {
      setPhase("away");
    }
  };
  onMount(() => void begin());
  return (
    <Switch>
      <Match when={phase() === "open"}><main class="main whole"><Sections /></main></Match>
      <Match when={phase() === "signin"}>
        <Card title="Console">
          <p>Sign in with an account that has the administrator role.</p>
          <Show when={why()}><p class="error" role="alert">{why()}</p></Show>
          <div class="actions"><button class="btn primary" onClick={() => auth.signIn("/console")}>Sign in</button></div>
        </Card>
      </Match>
      <Match when={phase() === "away"}>
        <Card title="The service is unreachable">
          <div class="actions"><button class="btn primary" onClick={() => void begin()}>Try again</button></div>
        </Card>
      </Match>
    </Switch>
  );
}
