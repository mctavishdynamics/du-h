// The other surfaces: transfers, trash, devices, storage and settings.

import { createMemo, createResource, createSignal, For, onCleanup, Show, type JSX, type ParentProps } from "solid-js";
import type { Job } from "../core/types";
import { KitFile } from "./Kit";
import { Dialog, FileButton, FilesButton, Icon, IconButton, Loaded, Secret, Skeleton, Standing, State, type Mark } from "./parts";
import {
  active, attempt, change, clearFinished, core, coverage, asks, coverageError, dismiss, epoch, forget, forgetDevice, forgotten, interrupted, jobs,
  keepDevice, kitKept, limit, limitUploads, loadAsks, loadCoverage, lockAfter, lockAfterMinutes, go, offline, openFolder, persistent, resumeSaved, say, setEpoch, setPhase, signOut, vault,
  type Ask, type Interrupted, type Target,
} from "./store";
import { left, plain, plural, save, size, when } from "./format";

function Page(p: ParentProps<{ title: string; onMenu: () => void; actions?: any }>) {
  return (
    <>
      <div class="bar">
        <IconButton class="menubtn" icon="menu" label="Vault menu" onClick={p.onMenu} />
        <h1 class="grow">{p.title}</h1>
        {p.actions}
      </div>
      <div class="content">
        <div class="page">{p.children}</div>
      </div>
    </>
  );
}

// -- transfers ---------------------------------------------------------------------------

export const STATES: Record<Job["state"], string> = {
  queued: "Queued", preparing: "Preparing", transferring: "Transferring", waitingForNetwork: "Waiting for network",
  paused: "Paused", blocked: "Needs you", publishing: "Publishing", complete: "Complete", canceled: "Canceled", failed: "Failed",
};

const ENDED: Job["state"][] = ["complete", "canceled", "failed"];

function JobRow(p: { job: Job }) {
  const [open, setOpen] = createSignal(false);
  const j = () => p.job;
  const up = () => j().direction === "upload";
  const moving = () => ["queued", "preparing", "transferring", "waitingForNetwork"].includes(j().state);
  const ended = () => ENDED.includes(j().state);
  const clash = () => j().state === "blocked" && /name collision/.test(j().error ?? "");
  const bad = () => ["blocked", "waitingForNetwork"].includes(j().state);
  return (
    <li>
      <div class="job" classList={{ ended: ended() && j().state !== "failed" }}>
        <Icon name={up() ? "upload" : "download"} />
        <div class="what">
          <button class="name-link cut" aria-expanded={open()} title="Details" onClick={() => setOpen(!open())}>{j().name}</button>
          <span class="small" classList={{ dim: !bad() && j().state !== "failed", stalled: bad(), failedText: j().state === "failed" }}>
            {STATES[j().state]}{j().reason ? `: ${j().reason}` : ""}
          </span>
        </div>
        <Show when={!ended()} fallback={<span />}>
          <div class="progress" role="progressbar" aria-label={`Progress of ${j().name}`} aria-valuemin="0" aria-valuemax="100"
            aria-valuenow={j().size ? Math.round((100 * j().done) / j().size) : 0}>
            <i style={{ transform: `scaleX(${j().size ? Math.min(1, j().done / j().size) : 0})` }} />
          </div>
        </Show>
        <span class="small dim right speed">
          {j().state === "transferring" && j().speed ? `${size(j().speed)}/s` : size(j().size)}
          <Show when={j().state === "transferring" && j().speed}><br />{left((j().size - j().done) / j().speed)}</Show>
        </span>
        <div class="actions">
          <Show when={up() && moving()}><IconButton icon="pause" label={`Pause ${j().name}`} onClick={() => core.post({ t: "pause", job: j().id })} /></Show>
          <Show when={up() && j().state === "paused"}><IconButton icon="play" label={`Resume ${j().name}`} onClick={() => core.post({ t: "resume", job: j().id })} /></Show>
          <Show when={clash()}>
            <button class="btn" onClick={() => core.post({ t: "resume", job: j().id, collision: "newVersion" })}>New version</button>
            <button class="btn" onClick={() => core.post({ t: "resume", job: j().id, collision: "keepBoth" })}>Keep both</button>
          </Show>
          <Show when={up() && !clash() && ["blocked", "failed"].includes(j().state)}>
            <button class="btn" onClick={() => core.post({ t: "resume", job: j().id })}>Try again</button>
          </Show>
          <Show when={up() && (moving() || ["paused", "blocked", "failed"].includes(j().state))}>
            <IconButton icon="close" label={`Cancel ${j().name}`} onClick={() => core.post({ t: "cancel", job: j().id })} />
          </Show>
          <Show when={!up() && j().state === "failed"}><IconButton icon="close" label={`Dismiss ${j().name}`} onClick={() => dismiss([j().id])} /></Show>
          <Show when={j().state === "complete" && up() && j().folder}><button class="btn quiet" onClick={() => void openFolder(j().folder, j().item)}>Show in folder</button></Show>
        </div>
      </div>
      <Show when={open()}>
        <dl class="facts small">
          <dt>Confirmed</dt><dd>{size(j().done)} of {size(j().size)}</dd>
          <Show when={j().retries}><dt>Retries</dt><dd>{j().retries}, {size(j().retried)} sent again</dd></Show>
          <Show when={moving()}><dt>If you close this tab</dt><dd>{up() ? "The upload stops. Choose the same file again to continue where it was." : "The download stops."}</dd></Show>
          <Show when={j().error}><dt>Error</dt><dd class="mono">{j().error}</dd></Show>
        </dl>
      </Show>
    </li>
  );
}

/** Rows of the interrupted uploads that show at once. */
const LISTED = 100;

/** Uploads that a closed page left. A browser may not open a file again by
 *  itself, so the owner chooses them, many at once. */
function InterruptedList() {
  const [more, setMore] = createSignal(1);
  const by = (u: Interrupted) => [...u.path, u.name ?? ""].join("/");
  const list = createMemo(() => [...interrupted()].sort((a, b) => by(a).localeCompare(by(b), undefined, { numeric: true })));
  const resume = (files: File[], of?: Interrupted) => {
    const unknown = resumeSaved(files, of ? [of] : undefined);
    if (!unknown) return;
    say(files.length === 1
      ? `${files[0].name} is not the file that was interrupted, or it changed since. Upload it as a new file instead.`
      : `${plural(unknown, "file")} ${unknown === 1 ? "is" : "are"} not among the interrupted ones, or changed since.`);
  };
  const where = (u: Interrupted) => (u.path.length ? `In ${u.path.join("/")}, ` : "");
  return (
    <section class="section">
      <h2>Interrupted when this page closed</h2>
      <p class="dim">
        {plural(list().length, "file")} {list().length === 1 ? "is" : "are"} not in the vault yet. Choose the same {list().length === 1 ? "file" : "files"} again;
        parts that arrived are checked and not sent twice.
      </p>
      <Show when={list().length > 1}>
        <div class="actions">
          <FilesButton label="Choose the files" primary onFiles={(f) => resume(f)} />
          <Show when={list().some((u) => u.path.length)}><FilesButton label="Choose the folder" folder onFiles={(f) => resume(f)} /></Show>
          <button class="btn" onClick={() => forget(list().map((u) => u.job))}>Forget all</button>
        </div>
      </Show>
      <ul class="table">
        <For each={list().slice(0, more() * LISTED)}>
          {(u) => (
            <li class="line">
              <span class="grow">
                <span class="lead file-name">{u.name ?? "A file whose name was not kept"}</span><br />
                <span class="small dim">{where(u)}{size(u.size)}, from {when(u.mtimeMs)}</span>
              </span>
              <Show when={list().length === 1}><FileButton label="Choose the file" primary onFile={(f) => resume([f], u)} /></Show>
              <button class="btn" aria-label={list().length === 1 ? undefined : `Forget ${u.name ?? "it"}`} onClick={() => forget([u.job])}>Forget it</button>
            </li>
          )}
        </For>
      </ul>
      <Show when={list().length > more() * LISTED}>
        <div><button class="btn" onClick={() => setMore((n) => n + 1)}>Show {Math.min(LISTED, list().length - more() * LISTED)} more of {list().length}</button></div>
      </Show>
    </section>
  );
}

export function Transfers(p: { onMenu: () => void }) {
  const [more, setMore] = createSignal<Record<string, number>>({});
  /** The identifiers by group. A message about progress changes a job and no
   *  group, so it draws one row and not the list. */
  const NEED = ["blocked", "failed"];
  const groups = createMemo(() => {
    const g: Record<string, string[]> = { "Needs you": [], "In progress": [], Finished: [] };
    for (const j of Object.values(jobs)) g[NEED.includes(j.state) ? "Needs you" : ENDED.includes(j.state) ? "Finished" : "In progress"].push(j.id);
    for (const l of Object.values(g)) l.reverse();
    return g;
  }, undefined, { equals: (a, b) => Object.keys(b).every((k) => a[k].length === b[k].length && a[k].every((x, i) => x === b[k][i])) });
  const listed = () => Object.values(groups()).some((g) => g.length);
  const finished = () => groups().Finished.length > 0;
  const all = (t: "pause" | "resume") => {
    for (const j of active()) if (j.direction === "upload") core.post({ t, job: j.id });
  };
  return (
    <Page title="Transfers" onMenu={p.onMenu} actions={
      <>
        <Show when={active().some((j) => j.state !== "paused" && j.direction === "upload")}><button class="btn" onClick={() => all("pause")}>Pause all</button></Show>
        <Show when={active().some((j) => j.state === "paused")}><button class="btn" onClick={() => all("resume")}>Resume all</button></Show>
        <Show when={finished()}><button class="btn" onClick={clearFinished}>Clear finished</button></Show>
        <label class="choice dim">
          Upload limit
          <select class="btn" value={limit()} onChange={(e) => limitUploads(Number(e.currentTarget.value))}>
            <option value="0">No limit</option>
            <option value="1048576">1 MiB/s</option>
            <option value="5242880">5 MiB/s</option>
            <option value="20971520">20 MiB/s</option>
          </select>
        </label>
      </>
    }>
      <Show when={interrupted().length}>
        <InterruptedList />
      </Show>
      <Show when={listed()} fallback={<Show when={!interrupted().length}><State><h2>No transfers</h2><p>Drop files anywhere in a folder to upload them. What moves shows here, with the reason when it stops.</p></State></Show>}>
        <For each={Object.keys(groups()).filter((g) => groups()[g].length)}>
          {(name) => {
            const show = () => (more()[name] ?? 1) * LISTED;
            const rest = () => (groups()[name]?.length ?? 0) - show();
            return (
              <section class="section">
                <h2>{name}</h2>
                <ul class="table"><For each={groups()[name]?.slice(0, show())}>{(id) => <Show when={jobs[id]}><JobRow job={jobs[id]} /></Show>}</For></ul>
                <Show when={rest() > 0}>
                  <div><button class="btn" onClick={() => setMore((m) => ({ ...m, [name]: (m[name] ?? 1) + 1 }))}>Show {Math.min(LISTED, rest())} more of {groups()[name].length}</button></div>
                </Show>
                <Show when={name === "Finished" && forgotten()}><p class="small dim">{plural(forgotten(), "earlier transfer")} complete.</p></Show>
              </section>
            );
          }}
        </For>
        <Show when={active().length}>
          <p class="small dim">Transfers run while this tab is open. For very large uploads the desktop app is more dependable: it goes on in the background.</p>
        </Show>
      </Show>
    </Page>
  );
}

// -- trash -----------------------------------------------------------------------------------

interface Trashed { id: string; name: string; kind: string; from: string; at: number; daysLeft: number; trashed: number; size: number }

export function Trash(p: { onMenu: () => void }) {
  const [read, { refetch }] = createResource(epoch, () => core.call("trashList") as Promise<{ items: Trashed[]; size: number }>);
  const items = () => read.latest?.items ?? [];
  const [picked, setPicked] = createSignal<Set<string>>(new Set<string>());
  const chosen = createMemo(() => items().filter((t) => picked().has(t.id)));
  /** What the question is about: some items, or the whole trash. */
  const [purge, setPurge] = createSignal<{ list: Trashed[]; all?: boolean; size: number } | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [more, setMore] = createSignal(1);
  const copies = () => coverage()?.targets.filter((t) => t.role !== "primary").length ?? 0;
  const what = (l: Trashed[]) => (l.length === 1 ? l[0].name : plural(l.length, "item"));
  /** What waits for an answer, because a name is taken where it was. */
  const [taken, setTaken] = createSignal<Trashed[] | null>(null);
  const restore = (l: Trashed[], keepBoth = false) =>
    attempt(async () => {
      setBusy(true);
      try {
        await change("untrashItem", { ids: l.map((t) => t.id), keepBoth }).catch((e) => {
          if (keepBoth || !/name collision|sibling named/i.test(String(e))) throw e;
          setTaken(l);
        });
        if (taken() && !keepBoth) return;
        setTaken(null);
        setPicked(new Set<string>());
        say(`${what(l)} ${l.length === 1 ? "is" : "are"} back.`);
      } finally {
        setBusy(false);
      }
    });
  const flip = (id: string) => setPicked((s) => {
    const n = new Set(s);
    if (!n.delete(id)) n.add(id);
    return n;
  });
  return (
    <Page title="Trash" onMenu={p.onMenu} actions={
      <Show when={vault()?.owner && items().length}>
        <button class="btn danger" disabled={offline() || busy()} onClick={() => setPurge({ list: items(), all: true, size: read.latest!.size })}>Empty trash</button>
      </Show>
    }>
      <Loaded of={read} retry={() => void refetch()}>
        <Show when={items().length} fallback={<State><h2>The trash is empty</h2><p>What you move to the trash stays here for 30 days and can be restored.</p></State>}>
          <section class="section">
            <Show when={vault()?.contribute}>
              <div class="line over">
                <label class="check grow">
                  <input type="checkbox" checked={chosen().length === items().length} onChange={(e) => setPicked(new Set(e.currentTarget.checked ? items().map((t) => t.id) : []))} />
                  <span>{chosen().length ? `${chosen().length} selected` : `${plural(items().length, "item")}, ${size(read.latest!.size)}`}</span>
                </label>
                <Show when={chosen().length}>
                  <button class="btn" disabled={offline() || busy()} onClick={() => void restore(chosen())}>Restore</button>
                  <Show when={vault()?.owner}>
                    <button class="btn danger" disabled={offline() || busy()} onClick={() => setPurge({ list: chosen(), size: chosen().reduce((n, t) => n + t.size, 0) })}>Delete for good</button>
                  </Show>
                </Show>
              </div>
            </Show>
            <ul class="table">
              <For each={items().slice(0, more() * LISTED)}>
                {(t) => (
                  <li class="line">
                    <Show when={vault()?.contribute}><label class="check"><input type="checkbox" aria-label={`Select ${t.name}`} checked={picked().has(t.id)} onChange={() => flip(t.id)} /></label></Show>
                    <Icon name={t.kind} />
                    <span class="grow cut">
                      <span class="lead" title={t.name}>{t.name}</span><br />
                      <span class="small dim">From {t.from === "/" ? "the top of the vault" : t.from}, {when(t.at * 1000)}; {t.daysLeft ? `${plural(t.daysLeft, "day")} left` : "past its 30 days, goes with the next cleanup"}</span>
                    </span>
                    <span class="dim right">{size(t.size)}</span>
                    <Show when={vault()?.contribute && !chosen().length}>
                      <button class="btn" aria-label={`Restore ${t.name}`} disabled={offline() || busy()} onClick={() => void restore([t])}>Restore</button>
                    </Show>
                  </li>
                )}
              </For>
            </ul>
            <Show when={items().length > more() * LISTED}>
              <div><button class="btn" onClick={() => setMore((n) => n + 1)}>Show {Math.min(LISTED, items().length - more() * LISTED)} more of {items().length}</button></div>
            </Show>
          </section>
        </Show>
      </Loaded>
      <Show when={taken()}>
        {(l) => (
          <Dialog title="This name is taken" onClose={() => setTaken(null)} footer={
            <>
              <button class="btn" onClick={() => setTaken(null)}>Leave in the trash</button>
              <button class="btn primary" disabled={busy()} onClick={() => void restore(l(), true)}>Keep both</button>
            </>
          }>
            <p>Another item is now where {what(l())} {l().length === 1 ? "was, with the same name" : "were, with the name of one of them"}. Keep both adds a number to the name of what comes back.</p>
          </Dialog>
        )}
      </Show>
      <Show when={purge()}>
        {(q) => (
          <Dialog title={q().all ? "Empty the trash?" : `Delete ${what(q().list)} for good?`} alert onClose={() => setPurge(null)} footer={
            <>
              <button class="btn" onClick={() => setPurge(null)}>{q().all || q().list.length > 1 ? "Keep them" : "Keep it"}</button>
              <button class="btn danger" disabled={busy()} onClick={async () => {
                setBusy(true);
                const { list, all } = q();
                await attempt(async () => {
                  await change("purgeItem", { ids: list.map((t) => t.id), trashed: list.map((t) => t.trashed) });
                  setPicked(new Set<string>());
                  say(all ? "The trash is empty." : `${what(list)} ${list.length === 1 ? "was" : "were"} deleted for good.`);
                });
                setBusy(false);
                setPurge(null);
              }}>{busy() ? "Deleting…" : q().all ? "Empty trash" : "Delete for good"}</button>
            </>
          }>
            <p>
              This removes {q().list.length > 1 ? `${plural(q().list.length, "item")}, everything in them` : q().list[0].kind === "folder" ? "the folder, everything in it" : "the file"} and
              every version, {size(q().size)} together. It cannot be undone.
            </p>
            <p class="dim">
              The storage is freed later, by a cleanup and after a waiting period{copies() ? ", at the other places too" : ""}. Independent backups keep
              their copies until their own time ends, and copies that someone already downloaded stay.
            </p>
          </Dialog>
        )}
      </Show>
    </Page>
  );
}

// -- devices -----------------------------------------------------------------------------------

interface DeviceRow { device: string; label: string | null; state: string; capabilities: string; lastSeen: number | null; thisDevice: boolean }

const CAN: Record<string, string> = { read: "read", contribute: "add and change files", manage: "own the vault", derive: "make previews", verify: "verify files" };
const can = (c: string) => c.split(",").map((x) => CAN[x] ?? x).join(", ");

function Approve(p: { ask: Ask; onClose: () => void }) {
  const [code, setCode] = createSignal("");
  const [label, setLabel] = createSignal("");
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  return (
    <Dialog title="Approve a new device" onClose={p.onClose}>
      <form class="section" onSubmit={async (e) => {
        e.preventDefault();
        setBusy(true);
        setError("");
        try {
          await core.call("approvePairing", { request: p.ask.request, code: code(), label: label().trim() });
          setEpoch((n) => n + 1);
          void loadAsks();
          say(`${label().trim()} may now open this vault.`);
          p.onClose();
        } catch (x) {
          setError(plain(x));
        }
        setBusy(false);
      }}>
        <p>Look at the new device and type or paste the code that it shows. Never use a code that someone sent you. If you did not start this yourself, reject the request.</p>
        <label class="field">Code on the new device
          <input class="input mono" autocomplete="off" spellcheck={false} value={code()} onInput={(e) => setCode(e.currentTarget.value.toUpperCase())} aria-invalid={!!error()} placeholder="XXXXX XXXXX XXXXX XXXXX" />
        </label>
        <label class="field">Name for the device
          <input class="input" value={label()} onInput={(e) => setLabel(e.currentTarget.value)} />
        </label>
        <p class="dim">It will be able to {can(p.ask.capabilities)}. It can never approve devices or delete files for good.</p>
        <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
        <footer>
          <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
          <button class="btn primary" disabled={busy() || code().replace(/[^A-Z0-9]/g, "").length < 20 || !label().trim()}>{busy() ? "Approving…" : "Approve"}</button>
        </footer>
      </form>
    </Dialog>
  );
}

export function Devices(p: { onMenu: () => void }) {
  const [rows, { refetch }] = createResource(epoch, async () => (await core.call("devices")).devices as DeviceRow[]);
  void loadAsks();
  const timer = setInterval(() => void loadAsks(), 4000);
  onCleanup(() => clearInterval(timer));
  const [approve, setApprove] = createSignal<Ask | null>(null);
  const [revoke, setRevoke] = createSignal<DeviceRow | null>(null);
  const [busy, setBusy] = createSignal(false);
  const current = () => rows.latest?.filter((d) => d.state === "current" && (vault()?.owner || d.thisDevice)) ?? [];
  const gone = () => (vault()?.owner && !rows.error ? (rows.latest?.filter((d) => d.state !== "current") ?? []) : []);
  return (
    <Page title="Devices" onMenu={p.onMenu}>
      <Show when={asks().length}>
        <section class="section">
          <h2>Waiting for your approval</h2>
          <ul class="table">
            <For each={asks()}>
              {(a) => (
                <li class="line">
                  <span class="grow"><span class="lead">A new device</span> <span class="dim">({a.platform})</span><br /><span class="small dim">Asks to {can(a.capabilities)}; the request ends {when(a.expiresAt * 1000)}</span></span>
                  <button class="btn primary" onClick={() => setApprove(a)}>Enter its code</button>
                  <button class="btn" onClick={() => void attempt(async () => { await core.call("rejectPairing", { request: a.request }); void loadAsks(); say("The request was rejected."); })}>Reject</button>
                </li>
              )}
            </For>
          </ul>
        </section>
      </Show>
      <section class="section">
        <h2>{vault()?.owner ? "Devices of this vault" : "This device"}</h2>
        <Loaded of={rows} retry={() => void refetch()}>
          <ul class="table">
            <For each={current()}>
              {(d) => (
                <li class="line">
                  <span class="grow"><span class="lead">{d.label ?? d.device.slice(0, 8)}</span>{d.thisDevice ? <span class="dim"> (this browser)</span> : ""}<br /><span class="small dim">Can {can(d.capabilities)}. Last seen {d.lastSeen ? when(d.lastSeen * 1000) : "never"}</span></span>
                  <Show when={vault()?.owner && !d.thisDevice}><button class="btn danger" disabled={offline()} onClick={() => setRevoke(d)}>Remove</button></Show>
                </li>
              )}
            </For>
          </ul>
        </Loaded>
        <p class="dim">{vault()?.owner ? "To add a device, open the drive on it and choose to join an existing vault. Its request then appears here." : "An owner device adds and removes devices."}</p>
      </section>
      <Show when={gone().length}>
        <section class="section">
          <h2>Removed</h2>
          <ul class="table"><For each={gone()}>{(d) => <li class="line dim">{d.label ?? d.device.slice(0, 8)}</li>}</For></ul>
        </section>
      </Show>
      <Show when={approve()} keyed>{(a) => <Approve ask={a} onClose={() => setApprove(null)} />}</Show>
      <Show when={revoke()}>
        {(d) => (
          <Dialog title={`Remove ${d().label ?? "this device"}?`} alert onClose={() => setRevoke(null)} footer={
            <>
              <button class="btn" onClick={() => setRevoke(null)}>Keep it</button>
              <button class="btn danger" disabled={busy()} onClick={async () => {
                setBusy(true);
                const x = d();
                await attempt(async () => { await change("revokeDevice", { device: x.device }); say(`${x.label ?? "The device"} was removed.`); });
                setBusy(false);
                setRevoke(null);
              }}>{busy() ? "Removing…" : "Remove"}</button>
            </>
          }>
            <p>The service refuses the device from now on, and previews that it made are no longer shown.</p>
            <p class="dim">It keeps what it already downloaded and the keys it already had. If it was stolen while unlocked, assume that its owner could read what the vault held until now.</p>
          </Dialog>
        )}
      </Show>
    </Page>
  );
}

// -- storage: copies and deletion ------------------------------------------------------------------

/** What the last complete comparison of a target found. */
function checkNote(t: Target): string {
  const c = t.check;
  if (!c?.checked) return "Not checked as a whole yet";
  const found = [
    c.lost ? `${plural(c.lost, "object")} missing or damaged, and no copy has them` : "",
    c.repaired ? `${plural(c.repaired, "damaged object")} repaired` : "",
  ].filter(Boolean);
  return `Checked ${when(c.at * 1000)}: ${plural(c.checked, "object")}, ${found.join("; ") || "all intact"}`;
}

const ROLE: Record<string, string> = { primary: "main copy", root: "recovery root", replica: "second copy" };
const KIND: Record<string, string> = { "server-local": "on the server", s3: "S3 storage" };

/** What the owner has to know first about the copies. A problem comes
 *  before a count, and a count is what the service says. */
function standing(all: Target[]): { mark: Mark; title: string; text: string } {
  const full = all.filter((t) => !t.lag && !t.failingSince && !t.check?.lost);
  const lost = all.find((t) => t.check?.lost);
  const away = all.find((t) => t.failingSince || t.lastError);
  const behind = all.find((t) => t.lag);
  if (lost) return { mark: "failed", title: `${lost.targetId} misses data that no copy has`, text: "Keep every device that still has the files. The details are below." };
  if (away) return { mark: "failed", title: `${away.targetId} cannot be reached`, text: full.length ? `${plural(full.length, "other place")} ${full.length === 1 ? "holds" : "hold"} everything. Copying goes on by itself when it answers.` : "Copying goes on by itself when it answers." };
  if (all.length === 1) return { mark: "pending", title: "There is only one copy", text: "If this storage is lost, the files are lost with it. Add a second storage target in the configuration of the service." };
  if (behind) return { mark: "pending", title: `${behind.targetId} is catching up`, text: `${plural(behind.lag, "revision")} and ${size(behind.pendingBytes)} are still to be copied.` };
  return { mark: "filled", title: `${all.length} places hold the whole vault`, text: "This is what the service says. A desktop app can check each copy through its own access." };
}

export function Storage(p: { onMenu: () => void }) {
  const [plans, { refetch }] = createResource(epoch, () => core.call("plans"));
  const open = (): any[] => (plans.error ? [] : (plans.latest?.plans ?? []).filter((x: any) => ["pending", "executing", "stale"].includes(x.state)));
  const [outlook, { refetch: again }] = createResource(
    () => vault()?.owner && epoch() + 1,
    () => core.call<{ expired: number; objects: number; bytes: number }>("cleanupOutlook"),
  );
  const due = () => !!outlook.latest && outlook.latest.expired + outlook.latest.objects > 0;
  /** What the question was asked about: the figures change while it runs. */
  const [asking, setAsking] = createSignal<{ expired: number; objects: number; bytes: number } | null>(null);
  const [busy, setBusy] = createSignal(false);
  void loadCoverage();
  return (
    <Page title="Storage and copies" onMenu={p.onMenu}>
      <Show when={coverage()} fallback={
        <Show when={coverageError()} fallback={<Skeleton />}>
          <div class="section"><p class="error" role="alert">{coverageError()}</p><div><button class="btn" onClick={() => void loadCoverage()}>Try again</button></div></div>
        </Show>
      }>
        {(c) => (
          <>
            <Standing flag="backedUp" mark={standing(c().targets).mark} title={standing(c().targets).title}>{standing(c().targets).text}</Standing>
            <section class="section">
              <h2>Where the vault is stored</h2>
              <ul class="table">
                <For each={c().targets}>
                  {(t) => (
                    <li class="line">
                      <span class="grow">
                        <span class="lead">{t.targetId}</span> <span class="dim">({ROLE[t.role] ?? t.role}, {KIND[t.kind] ?? t.kind})</span><br />
                        <Show when={t.failingSince}>{(since) => <><span class="small failedText">The service cannot reach it since {when(since() * 1000)}</span><br /></>}</Show>
                        <span class="small" classList={{ dim: !t.lastError, failedText: !!t.lastError }}>
                          {t.lag ? `${plural(t.lag, "revision")} behind, ${size(t.pendingBytes)} to copy` : `Holds everything up to revision ${t.covered}`}
                          {t.lastError ? `. ${t.lastError}` : ""}
                        </span><br />
                        <span class="small" classList={{ dim: !t.check?.lost, failedText: !!t.check?.lost }}>{checkNote(t)}</span><br />
                        <span class="small dim">
                          {t.confirmed ? `A device confirmed it up to revision ${t.confirmed.number}, ${when(t.confirmed.at * 1000)}` : "Not confirmed by a device yet; this is what the service says"}
                        </span>
                      </span>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          </>
        )}
      </Show>
      <Show when={vault()?.owner}>
        <section class="section">
          <h2>Cleanup</h2>
          <Loaded of={outlook} retry={() => void again()}>
            <div class="line">
              <span class="grow">
                <span class="lead">{due() ? `${size(outlook.latest!.bytes)} can be freed` : "Nothing to free"}</span><br />
                <span class="small dim">
                  {due()
                    ? `${plural(outlook.latest!.objects, "stored part")} of deleted files${outlook.latest!.expired ? `, with ${plural(outlook.latest!.expired, "item")} that ${outlook.latest!.expired === 1 ? "was" : "were"} in the trash for 30 days` : ""}, at every place.`
                    : "What you delete for good leaves the storage with a cleanup. This browser also looks once a day."}
                </span>
              </span>
              <Show when={due()}><button class="btn" disabled={offline()} onClick={() => setAsking({ ...outlook.latest! })}>Clean up</button></Show>
            </div>
          </Loaded>
        </section>
      </Show>
      <Show when={plans.error || plans.latest?.halted || open().length}>
        <section class="section">
          <h2>Planned deletions</h2>
          <Loaded of={plans} retry={() => void refetch()}>
            <Show when={plans.latest?.halted}>
              <p class="stalled">{plans.latest.halted}. Cancel the plan to let deletion go on.</p>
            </Show>
            <ul class="table">
              <For each={open()}>
                {(x: any) => (
                  <li class="line">
                    <span class="grow">
                      <span class="lead">{plural(x.report.delete.length, "object")}, {size(x.report.bytes)}</span> <span class="dim">({x.state})</span><br />
                      <span class="small dim">{x.reason}; at revision {x.revision}{x.state === "pending" ? `; runs ${when(x.executeAfter * 1000)}` : ""}{x.report.waiting ? `; waits: ${x.report.waiting}` : ""}</span>
                    </span>
                    <Show when={vault()?.owner && ["pending", "stale"].includes(x.state)}>
                      <button class="btn" onClick={() => void attempt(async () => { await core.call("cancelPlan", { plan: x.planId }); setEpoch((n) => n + 1); say("The plan was canceled."); })}>Cancel</button>
                    </Show>
                  </li>
                )}
              </For>
            </ul>
          </Loaded>
        </section>
      </Show>
      <Show when={asking()}>
        {(q) => (
        <Dialog title={`Free ${size(q().bytes)}?`} alert onClose={() => setAsking(null)} footer={
          <>
            <button class="btn" onClick={() => setAsking(null)}>Not now</button>
            <button class="btn danger" disabled={busy()} onClick={async () => {
              setBusy(true);
              await attempt(async () => {
                const r = await change("planCleanup", {});
                say(r.plans[0] ? `Planned. The storage is freed ${when(r.plans[0].executeAfter * 1000)}.` : "There was nothing left to free.");
              });
              setBusy(false);
              setAsking(null);
            }}>{busy() ? "Planning…" : "Clean up"}</button>
          </>
        }>
          <p>
            The service deletes {plural(q().objects, "stored part")} that only deleted files use, at every place, after a waiting period.
            <Show when={q().expired}> {plural(q().expired, "item")} past 30 days in the trash {q().expired === 1 ? "goes" : "go"} for good now.</Show>
          </p>
          <p class="dim">Until the waiting period ends you can cancel the plan here. Files that you still have are not touched.</p>
        </Dialog>
        )}
      </Show>
    </Page>
  );
}

// -- settings ------------------------------------------------------------------------------------------

/** One setting: what it is, and the button that changes it. */
function Setting(p: ParentProps<{ title: JSX.Element; text: string }>) {
  return (
    <li class="line">
      <span class="grow"><span class="lead">{p.title}</span><br /><span class="small dim">{p.text}</span></span>
      {p.children}
    </li>
  );
}

function NewPassphrase(p: { onClose: () => void }) {
  const [pass, setPass] = createSignal("");
  const [again, setAgain] = createSignal("");
  const [error, setError] = createSignal({ first: "", second: "" });
  const [busy, setBusy] = createSignal(false);
  return (
    <Dialog title="Change the unlock passphrase" onClose={p.onClose}>
      <form class="section" onSubmit={async (e) => {
        e.preventDefault();
        if (pass().length < 10) return void setError({ first: "Use at least 10 characters.", second: "" });
        if (pass() !== again()) return void setError({ first: "", second: "The two entries differ." });
        setBusy(true);
        try {
          await keepDevice(pass());
          say("The unlock passphrase is changed.");
          p.onClose();
        } catch (x) {
          setError({ first: "", second: plain(x) });
        }
        setBusy(false);
      }}>
        <p class="dim">It protects the keys in this browser only. Your other devices keep theirs.</p>
        <Secret label="New unlock passphrase" autocomplete="new-password" value={pass()} onInput={setPass} error={error().first} autofocus />
        <Secret label="Repeat the new passphrase" autocomplete="new-password" value={again()} onInput={setAgain} error={error().second} />
        <footer>
          <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
          <button class="btn primary" disabled={busy()}>{busy() ? "Changing…" : "Change it"}</button>
        </footer>
      </form>
    </Dialog>
  );
}

function Recovery() {
  const [error, setError] = createSignal("");
  const [note, setNote] = createSignal("");
  const state = () => vault()!.recovery;
  const lostKit = () => state() !== "recovery-ready" && !kitKept();
  const words = (): { mark: Mark; title: string; text: string } =>
    state() === "recovery-ready"
      ? { mark: "filled", title: "The recovery kit works", text: "It was reopened and restored a test file from storage. Keep two copies of it in separate places." }
      : state() === "kit-exported"
        ? { mark: "pending", title: "The recovery kit is not tested", text: "A kit was saved, but nobody knows yet whether it can restore your files. Choose the saved file to find out." }
        : { mark: "pending", title: "No recovery kit is saved", text: "If you lose this browser and have no other device, the files are lost." };
  const test = async (kit: string, passphrase?: string) => {
    setNote("");
    await core.call("verifyKit", { kit, ...(passphrase ? { passphrase } : {}) });
    setNote("The kit works.");
    await change("refresh", {});
  };
  const renew = async (kit: string, passphrase?: string) => {
    setNote("");
    await loadCoverage();
    const locations = coverage()?.targets.map((t) => t.location) ?? [];
    if (!locations.length) throw new Error("the service did not name its storage; try again");
    const k = await core.call("refreshKit", { kit, locations, ...(passphrase ? { passphrase } : {}) });
    save(`drive-recovery-kit-${vault()!.vaultId.slice(0, 8)}-renewed.txt`, k.kit);
    setNote("The new kit was saved. Test it, then replace your copies with it.");
  };
  return (
    <section class="section" aria-label="Recovery">
      <Standing flag="recoverable" mark={words().mark} title={words().title} actions={
        <>
          <Show when={state() !== "recovery-ready" && kitKept()}>
            <button class="btn primary" onClick={() => setPhase("kit")}>Save the kit</button>
          </Show>
          <KitFile label="Test a saved kit" busy="Restoring a test file…" primary={state() === "kit-exported" && !kitKept()} disabled={offline()} use={test} onError={setError} />
        </>
      }>
        {words().text}
      </Standing>
      <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
      <p role="status" class="note">{note()}</p>
      <Show when={lostKit()}>
        <p class="error">
          This browser no longer holds the kit, and this version cannot make another. If you have the saved file, test
          it. If not, create a new vault, move your files there and save its kit.
        </p>
      </Show>
      <ul class="table">
        <Setting title="Renew a saved kit" text="Do it after the storage moved. The new file has the same key and the present storage locations; the old one keeps working.">
          <KitFile label="Renew" busy="Making the new file…" disabled={offline()} use={renew} onError={setError} />
        </Setting>
      </ul>
      <p class="small dim">To recover without this service, keep the recovery reader that you downloaded separately with the kit. A web page can change; a program you already have cannot.</p>
    </section>
  );
}

/** Removing the device deletes its keys. The only way into the vault is not
 *  removed at all; everything else asks for the name of the device. */
function RemoveDevice(p: { onClose: () => void }) {
  const owner = () => !!vault()?.owner;
  const tested = () => vault()?.recovery === "recovery-ready";
  const [others] = createResource(
    () => owner() && !tested(),
    async () =>
      ((await core.call("devices")).devices as DeviceRow[]).some((d) => !d.thisDevice && d.state === "current" && d.capabilities.includes("manage")),
  );
  const checking = () => owner() && !tested() && others.loading;
  const only = () => owner() && !tested() && (!!others.error || others.latest !== true);
  const [typed, setTyped] = createSignal("");
  const label = () => vault()?.label ?? "";
  const fits = () => typed().trim() === label().trim();
  return (
    <Dialog title={only() && !checking() ? "This browser has the only key" : "Remove this device?"} alert onClose={p.onClose} footer={
      <>
        <button class="btn" classList={{ primary: !checking() && only() && !kitKept() }} onClick={p.onClose}>Keep it</button>
        <Show when={!checking() && only() && kitKept()}>
          <button class="btn primary" onClick={() => (p.onClose(), setPhase("kit"))}>Save and test the kit</button>
        </Show>
        <Show when={!checking() && !only()}>
          <button class="btn danger" disabled={!fits()} onClick={() => void forgetDevice()}>Remove it</button>
        </Show>
      </>
    }>
      <Show when={!checking()} fallback={<Skeleton rows={2} />}>
        <Show when={!only()} fallback={
          <>
            <p>
              {others.error
                ? "The service does not say whether another owner device exists, and the recovery kit is not tested."
                : "The recovery kit is not tested, and no other device owns this vault."}{" "}
              Without this browser nobody could open the files again, so it cannot be removed now.
            </p>
            <Show when={!kitKept()}><p class="dim">Test a saved kit under Recovery first.</p></Show>
          </>
        }>
          <p>
            This browser forgets its keys. To open the vault here again, you pair it from an owner device.
            {owner() ? " Keep the recovery kit: it opens the vault when no owner device is left." : ""}
          </p>
          <label class="field">
            <span>Type <b>{label()}</b> to remove it</span>
            <input class="input" autocomplete="off" spellcheck={false} value={typed()} onInput={(e) => setTyped(e.currentTarget.value)} />
          </label>
        </Show>
      </Show>
    </Dialog>
  );
}

export function Settings(p: { onMenu: () => void }) {
  const [name, setName] = createSignal(vault()?.name ?? "");
  const [changing, setChanging] = createSignal(false);
  const [removing, setRemoving] = createSignal(false);
  return (
    <Page title="Settings" onMenu={p.onMenu}>
      <Show when={vault()?.owner} fallback={<p class="dim">The owner device keeps the recovery kit and the name of this vault.</p>}>
        <Recovery />
        <section class="section">
          <h2>Vault</h2>
          <form class="inline" onSubmit={async (e) => {
            e.preventDefault();
            await attempt(async () => { await change("nameVault", { name: name() }); say("The vault has its new name on every device."); });
          }}>
            <label class="field">Name of the vault
              <input class="input" value={name()} placeholder="My files" autocomplete="off" onInput={(e) => setName(e.currentTarget.value)} />
            </label>
            <button class="btn low" disabled={offline() || !name().trim() || name().trim() === vault()?.name}>Save</button>
          </form>
        </section>
      </Show>
      <section class="section">
        <h2>This browser</h2>
        <ul class="table">
          <Show when={persistent() === false}>
            <Setting title={<span class="stalled">This browser may delete its keys when space is short</span>}
              text={vault()?.owner
                ? "It did not promise to keep them. Pair a second device and keep a tested recovery kit, so that you never depend on this browser."
                : "It did not promise to keep them. If that happens, pair this browser again from an owner device."}>
              <button class="btn" onClick={() => go("devices")}>Show devices</button>
            </Setting>
          </Show>
          <Setting title="Unlock passphrase" text="It protects the keys in this browser. The vault also locks when you choose Lock or close the tab.">
            <button class="btn" onClick={() => setChanging(true)}>Change the passphrase</button>
          </Setting>
          <Setting title="Lock by itself" text="After a time without input. It waits for transfers that run.">
            <select class="btn" aria-label="Lock after" value={lockAfter()} onChange={(e) => lockAfterMinutes(Number(e.currentTarget.value))}>
              <option value="15">After 15 minutes</option>
              <option value="60">After 1 hour</option>
              <option value="480">After 8 hours</option>
              <option value="0">Never</option>
            </select>
          </Setting>
          <Setting title="Account" text="Signing out locks the vault. The keys stay protected in this browser.">
            <button class="btn" onClick={() => void signOut()}>Sign out</button>
          </Setting>
          <Setting title="Remove this device" text="The browser forgets its keys. To come back you join the vault again from another device.">
            <button class="btn danger" onClick={() => setRemoving(true)}>Remove</button>
          </Setting>
        </ul>
      </section>
      <section class="section">
        <h2>About</h2>
        <dl class="facts">
          <dt>Vault</dt><dd class="mono">{vault()?.vaultId}</dd>
          <dt>This device</dt><dd>{vault()?.label}</dd>
          <dt>Verified history</dt><dd>Revision {vault()?.head}, {when((vault()?.verifiedAt ?? 0) * 1000)}</dd>
          <dt>Freshness</dt><dd>{vault()?.witnesses ? `${plural(vault()!.witnesses, "witness key")} pinned` : "No witness: this browser notices when history goes back, but cannot prove that it is the newest"}</dd>
          <dt>Protocol</dt><dd>Version 1, not externally reviewed. Keep another copy of files you cannot replace.</dd>
        </dl>
      </section>
      <Show when={changing()}><NewPassphrase onClose={() => setChanging(false)} /></Show>
      <Show when={removing()}>
        <RemoveDevice onClose={() => setRemoving(false)} />
      </Show>
    </Page>
  );
}
