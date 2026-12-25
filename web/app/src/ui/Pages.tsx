// The other surfaces: transfers, trash, devices, storage and settings.

import { createMemo, createResource, createSignal, For, onCleanup, Show, type ParentProps } from "solid-js";
import { device } from "../core/device";
import type { Entry, Job, Usage } from "../core/types";
import { Confirm } from "./Decide";
import { Approve, AskOwner, can, OnlyOwner } from "./Owner";
import { Recovery } from "./Recovery";
import { FolderPicker } from "./Files";
import { Dialog, evidence, FileButton, FilesButton, Icon, IconButton, Loaded, publishing, Secret, Setting, Skeleton, Standing, State, Strip, type Flag } from "./parts";
import {
  active, attempt, cachedPreviews, change, clearFinished, clearPreviews, close, decide, prepareKeys, resolve, serviceBuild, temporary, core, coverage, asks, coverageError, dismiss, epoch, forget, forgetDevice, forgotten, interrupted, jobs,
  keepDevice, kitKept, limit, limitUploads, loadAsks, loadCoverage, lockAfter, lockAfterMinutes, go, indexing, offline, openFolder, persistent, rebuildIndex, resumeSaved, say, setEpoch, setPhase, signOut, vault, verifiedAt,
  type Ask, type Head, type Interrupted, type DatabaseBackup, type Placement, type Target,
} from "./store";
import { DeploymentSetting } from "./Deployment";
import { LimitSetting, LimitWaits, type Limit } from "./Limit";
import { isWorker, Worker, WorkerLimits, type WorkerState } from "./Worker";
import { left, plain, plural, size, when } from "./format";
import { AccountSetting, readAccount } from "./Account";
import { called, flags, holding, provider, rooms, standing } from "./copies";
import { SHARED } from "../core/place";

export function Page(p: ParentProps<{ title: string; onMenu: () => void; actions?: any }>) {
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

/** The marks of an upload once its record is being saved: those of its file
 *  as soon as the vault has it, and none when the version is gone again. */
function marks(j: Job, held: Record<string, Entry>): Flag[] {
  if (j.direction !== "upload" || ["failed", "canceled"].includes(j.state)) return [];
  if (j.publishing) return publishing();
  const e = j.state === "complete" && j.version ? held[j.version] : undefined;
  if (!e) return [];
  return evidence(e).map((f) =>
    f.id === "preview" && f.mark === "hollow" && e.media ? { ...f, text: "Its folder shows whether it has a preview." } : f);
}

function JobRow(p: { job: Job; held: Record<string, Entry> }) {
  const [open, setOpen] = createSignal(false);
  const j = () => p.job;
  const up = () => j().direction === "upload";
  const moving = () => ["queued", "preparing", "transferring", "waitingForNetwork"].includes(j().state);
  const ended = () => ENDED.includes(j().state);
  const homeless = () => j().state === "blocked" && /missing destination|no longer in the vault/.test(j().error ?? "");
  const [choosing, setChoosing] = createSignal(false);
  const clash = () => j().state === "blocked" && /name collision/.test(j().error ?? "");
  const bad = () => ["blocked", "waitingForNetwork"].includes(j().state) || !!j().conflict;
  return (
    <li>
      <div class="job" classList={{ ended: ended() && j().state !== "failed", beside: !!j().conflict }}>
        <Icon name={up() ? "upload" : "download"} />
        <div class="what">
          <button class="name-link cut" aria-expanded={open()} title="Details" onClick={() => setOpen(!open())}>{j().name}</button>
          <span class="small" classList={{ dim: !bad() && j().state !== "failed", stalled: bad(), failedText: j().state === "failed" }}>
            {STATES[j().state]}{j().reason ? `: ${j().reason}` : ""}
          </span>
          <Show when={marks(j(), p.held).length}><Strip flags={marks(j(), p.held)} /></Show>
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
          <Show when={homeless()}><button class="btn" onClick={() => setChoosing(true)}>Choose a folder</button></Show>
          <Show when={up() && !clash() && !homeless() && ["blocked", "failed"].includes(j().state)}>
            <button class="btn" onClick={() => core.post({ t: "resume", job: j().id })}>Try again</button>
          </Show>
          <Show when={up() && (moving() || ["paused", "blocked", "failed"].includes(j().state))}>
            <IconButton icon="close" label={`Cancel ${j().name}`} onClick={() => core.post({ t: "cancel", job: j().id })} />
          </Show>
          <Show when={!up() && j().state === "failed"}><IconButton icon="close" label={`Dismiss ${j().name}`} onClick={() => dismiss([j().id])} /></Show>
          <Show when={j().state === "complete" && up() && j().folder}><button class="btn quiet" onClick={() => void openFolder(j().folder, j().item)}>Show in folder</button></Show>
        </div>
      </div>
      <Show when={choosing()}>
        <FolderPicker title={`Where to put ${j().name}?`} button="Upload here" exclude={[]} onClose={() => setChoosing(false)}
          onPick={(folder) => (setChoosing(false), core.post({ t: "resume", job: j().id, folder }))} />
      </Show>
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
  const known = () => list().filter((u) => !u.unreadable);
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
        {plural(list().length, "file")} {list().length === 1 ? "is" : "are"} not in the vault yet.
        {known().length ? ` Choose the same ${known().length === 1 ? "file" : "files"} again; parts that arrived are checked and not sent twice.` : ""}
      </p>
      <Show when={list().length > 1}>
        <div class="actions">
          <Show when={known().length}><FilesButton label="Choose the files" primary onFiles={(f) => resume(f)} /></Show>
          <Show when={list().some((u) => u.path.length)}><FilesButton label="Choose the folder" folder onFiles={(f) => resume(f)} /></Show>
          <button class="btn" onClick={() => forget(list().map((u) => u.job))}>Forget all</button>
        </div>
      </Show>
      <ul class="table">
        <For each={list().slice(0, more() * LISTED)}>
          {(u) => (
            <li class="line">
              <span class="grow">
                <span class="lead file-name">{u.name ?? (u.unreadable ? "One more upload was interrupted" : "A file whose name was not kept")}</span><br />
                <span class="small dim">{u.unreadable ? "This browser can no longer read which file it was. If something is missing in its folder, upload it again." : `${where(u)}${size(u.size)}, from ${when(u.mtimeMs)}`}</span>
              </span>
              <Show when={list().length === 1 && !u.unreadable}><FileButton label="Choose the file" primary onFile={(f) => resume([f], u)} /></Show>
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
  /** While the pointer is over the lists, each row stays where it is. */
  const [pointing, setPointing] = createSignal(false);
  const groups = createMemo((last: Record<string, string[]> | undefined) => {
    const g: Record<string, string[]> = { "Needs you": [], "In progress": [], Finished: [] };
    if (last && pointing()) {
      const had = new Set<string>();
      for (const k of Object.keys(g)) for (const id of last[k]) if (jobs[id]) g[k].push(id), had.add(id);
      for (const id of Object.keys(jobs)) if (!had.has(id)) g["In progress"].push(id);
      return g;
    }
    for (const j of Object.values(jobs)) g[NEED.includes(j.state) ? "Needs you" : ENDED.includes(j.state) ? "Finished" : "In progress"].push(j.id);
    for (const l of Object.values(g)) l.reverse();
    return g;
  }, undefined, { equals: (a, b) => Object.keys(b).every((k) => a[k].length === b[k].length && a[k].every((x, i) => x === b[k][i])) });
  /** The versions that the vault still has. A mark never speaks for one that
   *  was deleted for good since. */
  const [held] = createResource(
    () => `${epoch()} ${Object.values(jobs).map((j) => (j.state === "complete" && j.direction === "upload" && j.version) || "").filter(Boolean).join(" ")}`,
    async (key): Promise<Record<string, Entry>> => {
      const versions = key.split(" ").slice(1).filter(Boolean);
      if (!versions.length) return {};
      const r = await core.call<{ holds: Entry[] }>("holds", { versions }).catch(() => ({ holds: [] }));
      return Object.fromEntries(r.holds.map((e) => [e.version, e]));
    },
  );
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
        <div class="as-is" onPointerEnter={(e) => e.pointerType !== "touch" && setPointing(true)} onPointerLeave={() => setPointing(false)}>
        <For each={Object.keys(groups()).filter((g) => groups()[g].length)}>
          {(name) => {
            const show = () => (more()[name] ?? 1) * LISTED;
            const rest = () => (groups()[name]?.length ?? 0) - show();
            return (
              <section class="section">
                <h2>{name}</h2>
                <ul class="table"><For each={groups()[name]?.slice(0, show())}>{(id) => <Show when={jobs[id]}><JobRow job={jobs[id]} held={held.latest ?? {}} /></Show>}</For></ul>
                <Show when={rest() > 0}>
                  <div><button class="btn" onClick={() => setMore((m) => ({ ...m, [name]: (m[name] ?? 1) + 1 }))}>Show {Math.min(LISTED, rest())} more of {groups()[name].length}</button></div>
                </Show>
                <Show when={name === "Finished" && forgotten()}><p class="small dim">{plural(forgotten(), "earlier transfer")} complete.</p></Show>
              </section>
            );
          }}
        </For>
        </div>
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
  /** A restore that waits for an answer: a folder is gone, or a name is taken. */
  interface Choice { list: Trashed[]; gone: boolean; params: { folder?: string; onlyGone?: boolean; keepBoth?: boolean } }
  const [choice, setChoice] = createSignal<Choice | null>(null);
  const [placing, setPlacing] = createSignal<Choice | null>(null);
  const restore = (l: Trashed[], params: Choice["params"] = {}) =>
    attempt(async () => {
      setBusy(true);
      try {
        await change("untrashItem", { ids: l.map((t) => t.id), ...params });
      } catch (e) {
        const m = (e as Error).message ?? "";
        const gone = /^folder gone:/.test(m);
        if (!gone && (params.keepBoth || !/name collision|sibling named/i.test(m))) throw e;
        return void setChoice({ list: l, gone, params });
      } finally {
        setBusy(false);
      }
      setChoice(null);
      setPicked(new Set<string>());
      say(`${what(l)} ${l.length === 1 ? "is" : "are"} back.`);
    });
  /** Into another folder goes only what has none of its own any more. */
  const place = (c: Choice, folder: string) => {
    setPlacing(null);
    setChoice(null);
    void restore(c.list, { ...c.params, folder, onlyGone: true });
  };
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
      <Show when={choice()}>
        {(c) => (
          <Show when={c().gone} fallback={
            <Dialog title="This name is taken" onClose={() => setChoice(null)} footer={
              <>
                <button class="btn" onClick={() => setChoice(null)}>Leave in the trash</button>
                <button class="btn primary" disabled={busy()} onClick={() => void restore(c().list, { ...c().params, keepBoth: true })}>Keep both</button>
              </>
            }>
              <p>Another item is now where {what(c().list)} {c().list.length === 1 ? "goes, with the same name" : "go, with the name of one of them"}. Keep both adds a number to the name of what comes back.</p>
            </Dialog>
          }>
            <Dialog title="Its folder is gone" onClose={() => setChoice(null)} footer={
              <>
                <button class="btn" onClick={() => setChoice(null)}>Leave in the trash</button>
                <button class="btn" disabled={busy()} onClick={() => { setPlacing(c()); setChoice(null); }}>Choose a folder</button>
                <button class="btn primary" disabled={busy()} onClick={() => place(c(), vault()!.root)}>Restore to the top of the vault</button>
              </>
            }>
              <p>{c().list.length === 1 ? `The folder that held ${what(c().list)} is no longer in the vault.` : `For some of the ${what(c().list)}, the folder that held them is no longer in the vault. The others go back to theirs.`}</p>
            </Dialog>
          </Show>
        )}
      </Show>
      <Show when={placing()}>
        {(c) => <FolderPicker title={`Where to restore ${what(c().list)}?`} button="Restore here" exclude={[]} onClose={() => setPlacing(null)} onPick={(id) => place(c(), id)} />}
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

interface DeviceRow { device: string; label: string | null; state: string; capabilities: string; lastSeen: number | null; thisDevice: boolean; lacksKeys?: boolean; worker?: WorkerState | null }

export function Devices(p: { onMenu: () => void }) {
  const [rows, { refetch }] = createResource(epoch, async () => (await core.call("devices")).devices as DeviceRow[]);
  void loadAsks();
  const timer = setInterval(() => void loadAsks(), 4000);
  // What a worker reports changes without a change of the vault.
  const look = setInterval(() => rows.latest?.some((d) => d.state === "current" && isWorker(d.capabilities)) && !document.hidden && void refetch(), 5000);
  onCleanup(() => (clearInterval(timer), clearInterval(look)));
  const [approve, setApprove] = createSignal<Ask | null>(null);
  const [revoke, setRevoke] = createSignal<DeviceRow | null>(null);
  const [owning, setOwning] = createSignal(false);
  const [limited, setLimited] = createSignal<DeviceRow | null>(null);
  const [sending, setSending] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  /** The name of a device that is in the vault already and asks for more. */
  const known = (a: Ask) => rows.latest?.find((d) => d.device === a.device && d.state === "current")?.label ?? undefined;
  const current = () => rows.latest?.filter((d) => d.state === "current" && (vault()?.owner || d.thisDevice)) ?? [];
  const gone = () => (vault()?.owner && !rows.error ? (rows.latest?.filter((d) => d.state !== "current") ?? []) : []);
  return (
    <Page title="Devices" onMenu={p.onMenu}>
      <Show when={!SHARED}><OnlyOwner asks={asks().some((a) => !a.outdated)} others={current().some((d) => !d.thisDevice && !isWorker(d.capabilities))} /></Show>
      <Show when={asks().length}>
        <section class="section">
          <h2>Waiting for your approval</h2>
          <ul class="table">
            <For each={asks()}>
              {(a) => (
                <li class="line">
                  <span class="grow">
                    <span class="lead">{known(a) ? `${known(a)} asks for full access` : "A new device"}</span> <span class="dim">({a.platform})</span><br />
                    <span class="small dim">{known(a) ? "It is in this vault already" : a.capabilities.includes("manage") ? "Asks for full access" : can(a.capabilities).replace(/^Can/, "Asks to")}; the request ends {when(a.expiresAt * 1000)}</span>
                    <Show when={a.outdated}>
                      <br /><span class="small stalled">{a.newer
                        ? "This page is older than the app on that device. Reload it, and then approve the request here."
                        : "The app on that device needs an update before it can join. In a browser, reload the page there. Then ask again from it."}</span>
                    </Show>
                  </span>
                  <Show when={!a.outdated} fallback={<Show when={a.newer}><button class="btn primary" onClick={() => location.reload()}>Reload this page</button></Show>}>
                    <button class="btn primary" onClick={() => setApprove(a)}>Enter its code</button>
                  </Show>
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
              {(d) => (<>
                <li class="line">
                  <span class="grow"><span class="lead">{d.label ?? d.device.slice(0, 8)}</span>{d.thisDevice ? <span class="dim"> (this browser)</span> : ""}<br /><span class="small dim">{can(d.capabilities).replace(/^Can/, "Limited access: can")}. Last seen {d.lastSeen ? when(d.lastSeen * 1000) : "never"}</span><Show when={d.lacksKeys}><br /><span class="small stalled">Lacks the newest keys. Send them again below.</span></Show></span>
                  <Show when={vault()?.owner && !d.thisDevice}><button class="btn danger" disabled={offline()} onClick={() => setRevoke(d)}>Remove</button></Show>
                  <Show when={!SHARED && !vault()?.owner && d.thisDevice && vault()!.ownerDevices > 1 && !temporary()}><button class="btn" disabled={offline()} onClick={() => setOwning(true)}>Get full access</button></Show>
                </li>
                <Show when={vault()?.owner && isWorker(d.capabilities)}>
                  <li class="line"><Worker device={d.device} label={d.label ?? d.device.slice(0, 8)} state={d.worker} changed={() => void refetch()} onLimits={() => setLimited(d)} /></li>
                </Show>
              </>)}
            </For>
          </ul>
        </Loaded>
        <Show when={vault()?.owner && current().length > 1}>
          <ul class="table">
            <Setting title="A device does not see new files" text="It may lack keys that the vault got since. This browser sends the present keys to every device again; the vault does not change.">
              <button class="btn" disabled={offline() || sending()} onClick={() => void attempt(async () => {
                setSending(true);
                await core.call("sendKeys").finally(() => setSending(false));
                say("The keys were sent. The other device has them when it looks at the vault next.");
              })}>{sending() ? "Sending…" : "Send the keys again"}</button>
            </Setting>
          </ul>
        </Show>
        <p class="dim">{SHARED
          ? vault()?.owner ? "Each device joins this folder by itself, also your own ones: choose Join a shared folder on it. Its request then appears here." : "The owner of the folder adds and removes devices. To use it on another device of yours, choose Join a shared folder there."
          : vault()?.owner ? "To add a device, open the drive on it and choose to join an existing vault. Its request then appears here." : "A device with full access adds and removes devices."}</p>
      </section>
      <Show when={gone().length}>
        <section class="section">
          <h2>Removed</h2>
          <ul class="table"><For each={gone()}>{(d) => <li class="line dim">{d.label ?? d.device.slice(0, 8)}</li>}</For></ul>
        </section>
      </Show>
      <Show when={approve()} keyed>{(a) => <Approve ask={a} known={known(a)} onClose={() => setApprove(null)} />}</Show>
      <Show when={limited()} keyed>{(d) => <WorkerLimits device={d.device} label={d.label ?? d.device.slice(0, 8)} order={d.worker?.order} changed={() => void refetch()} onClose={() => setLimited(null)} />}</Show>
      <Show when={owning()}><AskOwner onClose={() => setOwning(false)} /></Show>
      <Show when={revoke()}>
        {(d) => (
          <Dialog title={`Remove ${d().label ?? "this device"}?`} alert onClose={() => setRevoke(null)} footer={
            <>
              <button class="btn" onClick={() => setRevoke(null)}>Keep it</button>
              <button class="btn danger" disabled={busy()} onClick={async () => {
                setBusy(true);
                const x = d();
                await attempt(async () => { await prepareKeys(); await change("revokeDevice", { device: x.device }); say(`${x.label ?? "The device"} was removed.`); });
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
  // The service reads each copy there back once, when it writes it.
  if (t.role === "customer") return "The service read back what it wrote there. The desktop app checks it again through your own access";
  const c = t.check;
  if (!c?.checked) return "Not checked as a whole yet";
  const found = [
    c.lost ? `${plural(c.lost, "object")} missing or damaged, and no copy has them` : "",
    c.unreadable ? `${plural(c.unreadable, "object")} could not be read` : "",
    c.repaired ? `${plural(c.repaired, "damaged object")} repaired` : "",
    c.unexplained ? `${plural(c.unexplained, "object")} gone since the database was restored, for the operator to explain` : "",
  ].filter(Boolean);
  return `Checked ${when(c.at * 1000)}: ${plural(c.checked, "object")}, ${found.join("; ") || "all intact"}`;
}

const ROLE: Record<string, string> = { primary: "main copy", root: "recovery root", replica: "second copy", customer: "a copy of yours" };
const KIND: Record<string, string> = { "server-local": "on the server", s3: "S3 storage" };

/** The backup of the database of the service, in one line. */
function backup(b: DatabaseBackup): { bad: boolean; text: string } {
  const safe = "Without it no file is lost, but a repair of the service takes longer.";
  if (b.testProblem) return { bad: true, text: `Database backup: the last restore test failed (${b.testProblem}). ${safe}` };
  if (b.state === "good") return { bad: false, text: `Database backup: works, last ${b.at ? when(b.at * 1000) : "today"}${b.testedAt ? `; a restore was tested ${when(b.testedAt * 1000)}` : ""}.` };
  if (b.state === "late") return { bad: true, text: `Database backup: late${b.at ? `, the last one is from ${when(b.at * 1000)}` : ""}. Its operator should look at the backup. ${safe}` };
  if (b.state === "off") return { bad: true, text: `Database backup: off. The operator turns it on in the deployment. ${safe}` };
  return { bad: false, text: `Database backup: not known; the service heard of none. ${safe}` };
}

/** What the vault takes of its quota. Each file counts once, not once for
 *  each copy. */
function Space(p: { usage: Usage }) {
  const u = () => p.usage;
  const part = (n: number) => (u().quotaBytes ? Math.min(1, n / u().quotaBytes) : 1);
  const taken = () => u().usedBytes + u().reservedBytes;
  return (
    <section class="section">
      <h2>Space</h2>
      <div class="space">
        <div><b>{size(u().usedBytes)}</b> of {size(u().quotaBytes)} used</div>
        <div class="progress" classList={{ tight: part(taken()) >= 0.8 }} role="meter" aria-label="Space used" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(100 * part(taken()))}>
          <i style={{ transform: `scaleX(${part(taken())})` }} />
        </div>
        <span class="small dim">
          {size(Math.max(0, u().quotaBytes - taken()))} free{u().reservedBytes ? `, ${size(u().reservedBytes)} held for uploads that are not finished` : ""}. Second copies do not count.
        </span>
      </div>
    </section>
  );
}

/** What a cleanup would delete now. */
interface Outlook { expired: number; versions: number; objects: number; bytes: number }

export function Storage(p: { onMenu: () => void }) {
  const [plans, { refetch }] = createResource(epoch, () => core.call("plans"));
  const open = (): any[] => (plans.error ? [] : (plans.latest?.plans ?? []).filter((x: any) => ["pending", "executing", "stale"].includes(x.state)));
  const [outlook, { refetch: again }] = createResource(
    () => vault()?.owner && epoch() + 1,
    () => core.call<Outlook>("cleanupOutlook"),
  );
  const due = () => !!outlook.latest && outlook.latest.expired + outlook.latest.versions + outlook.latest.objects > 0;
  /** What the question was asked about: the figures change while it runs. */
  const [asking, setAsking] = createSignal<Outlook | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [limit] = createResource(
    () => vault()?.owner && epoch() + 1,
    () => core.call<Limit>("versionLimit").catch(() => null),
  );
  void loadCoverage();
  const [account] = createResource(epoch, () => readAccount().catch(() => null));
  const now = (c: { targets: Target[]; placement?: Placement }) => standing(c.targets, c.placement, !!account.latest?.hosted && !SHARED);
  return (
    <Page title="Storage and copies" onMenu={p.onMenu}>
      <DeploymentSetting waiting />
      <Show when={limit.latest?.waits}><LimitWaits limit={limit.latest!} /></Show>
      <Show when={coverage()} fallback={
        <Show when={coverageError()} fallback={<Skeleton />}>
          <div class="section"><p class="error" role="alert">{coverageError()}</p><div><button class="btn" onClick={() => void loadCoverage()}>Try again</button></div></div>
        </Show>
      }>
        {(c) => (
          <>
            <Standing flag="backedUp" mark={now(c()).mark} title={now(c()).title}>{now(c()).text}</Standing>
            <Show when={c().usage}>{(u) => <Space usage={u()} />}</Show>
            <section class="section">
              <h2>Where the vault is stored</h2>
              <ul class="table">
                <For each={c().targets}>
                  {(t) => (
                    <li class="line">
                      <span class="grow">
                        <span class="lead">{called(t)}</span> <span class="dim">({ROLE[t.role] ?? t.role}, {KIND[t.kind] ?? t.kind})</span><br />
                        <Show when={t.failingSince}>{(since) => <><span class="small failedText">The service cannot reach it since {when(since() * 1000)}</span><br /></>}</Show>
                        <span class="small" classList={{ dim: !t.lastError, failedText: !!t.lastError }}>
                          {holding(t)}
                          {t.lastError ? `. ${t.lastError}` : ""}
                        </span><br />
                        <span class="small" classList={{ dim: !t.check?.lost, failedText: !!t.check?.lost }}>{checkNote(t)}</span><br />
                        <Show when={t.missing}>{(n) => <><span class="small failedText">Lacks {plural(n(), "object")} that no other place can give</span><br /></>}</Show>
                        <Show when={t.extraError}>{(why) => <><span class="small stalled">Previews were not copied here: {why()}</span><br /></>}</Show>
                        <Show when={t.stored}>{(s) => <><span class="small dim">{size(s().bytes)} in {plural(s().objects, "object")}</span><br /></>}</Show>
                        <Show when={t.report} fallback={<Show when={t.role !== "customer"}><span class="small dim">{provider(t, when)}</span><br /></Show>}>
                          {(r) => (
                            <details class="small" classList={{ dim: r().fit, failedText: !r().fit }}>
                              <summary>{provider(t, when)}</summary>
                              <For each={flags(t)}>{(f) => <>{f}<br /></>}</For>
                            </details>
                          )}
                        </Show>
                        <For each={rooms(t)}>{(r) => <><span class="small dim">{r}</span><br /></>}</For>
                        <Show when={t.space}>
                          {(s) => <><span class="small" classList={{ dim: s().freeBytes >= s().totalBytes / 10, stalled: s().freeBytes < s().totalBytes / 10 }}>{size(s().freeBytes)} of {size(s().totalBytes)} free on it</span><br /></>}
                        </Show>
                        <span class="small dim">
                          {t.confirmed ? `A device confirmed it up to revision ${t.confirmed.number}, ${when(t.confirmed.at * 1000)}` : "Not confirmed by a device yet; this is what the service says"}
                        </span>
                      </span>
                    </li>
                  )}
                </For>
              </ul>
              <Show when={c().databaseBackup}>
                {(b) => <p class="small" classList={{ dim: !backup(b()).bad, stalled: backup(b()).bad }}>{backup(b()).text}</p>}
              </Show>
            </section>
          </>
        )}
      </Show>
      <Show when={vault()?.owner && limit.latest}>{(l) => <LimitSetting limit={l()} />}</Show>
      <Show when={vault()?.owner}>
        <section class="section">
          <h2>Cleanup</h2>
          <Loaded of={outlook} retry={() => void again()}>
            <div class="line">
              <span class="grow">
                <span class="lead">{due() ? `${size(outlook.latest!.bytes)} can be freed` : "Nothing to free"}</span><br />
                <span class="small dim">
                  {due()
                    ? `${plural(outlook.latest!.objects, "stored part")} of deleted files${outlook.latest!.expired ? `, with ${plural(outlook.latest!.expired, "item")} that ${outlook.latest!.expired === 1 ? "was" : "were"} in the trash for 30 days` : ""}${outlook.latest!.versions ? `, with ${plural(outlook.latest!.versions, "earlier version")} beyond the limit` : ""}, at every place.`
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
                const r = await change("planCleanup", {}, true);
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
            <Show when={q().versions}> {plural(q().versions, "earlier version")} beyond your limit {q().versions === 1 ? "goes" : "go"} for good now.</Show>
          </p>
          <p class="dim">Until the waiting period ends you can cancel the plan here. Files that you still have are not touched.</p>
        </Dialog>
        )}
      </Show>
      <DeploymentSetting />
    </Page>
  );
}

// -- settings ------------------------------------------------------------------------------------------

function NewPassphrase(p: { onClose: () => void }) {
  const [present, setPresent] = createSignal("");
  const [pass, setPass] = createSignal("");
  const [again, setAgain] = createSignal("");
  const none = { present: "", first: "", second: "" };
  const [error, setError] = createSignal(none);
  const [busy, setBusy] = createSignal(false);
  return (
    <Dialog title="Change the unlock passphrase" onClose={p.onClose}>
      <form class="section" onSubmit={async (e) => {
        e.preventDefault();
        if (pass().length < 10) return void setError({ ...none, first: "Use at least 10 characters." });
        if (pass() !== again()) return void setError({ ...none, second: "The two entries differ." });
        setBusy(true);
        setError(none);
        const state = (await device.get())?.state;
        const fits = await core.call("checkPassphrase", { state, passphrase: present() }).then(() => true, () => false);
        if (!fits) return void (setBusy(false), setError({ ...none, present: "This is not the present passphrase." }));
        try {
          await keepDevice(pass());
          say("The unlock passphrase is changed.");
          p.onClose();
        } catch (x) {
          setError({ ...none, second: plain(x) });
        }
        setBusy(false);
      }}>
        <p class="dim">It protects the keys in this browser only. Your other devices keep theirs.</p>
        <Secret label="Present passphrase" autocomplete="current-password" value={present()} onInput={setPresent} error={error().present} autofocus />
        <Secret label="New passphrase, at least 10 characters" autocomplete="new-password" value={pass()} onInput={setPass} error={error().first} />
        <Secret label="Repeat it" autocomplete="new-password" value={again()} onInput={setAgain} error={error().second} />
        <footer>
          <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
          <button class="btn primary" disabled={busy()}>{busy() ? "Changing…" : "Change it"}</button>
        </footer>
      </form>
    </Dialog>
  );
}

/** Removing the device deletes its keys. The only way into the vault is not
 *  removed at all; everything else asks for the name of the device. */
function RemoveDevice(p: { onClose: () => void }) {
  const owner = () => !!vault()?.owner;
  const tested = () => vault()?.recovery === "recovery-ready";
  const last = () => owner() && vault()!.ownerDevices <= 1;
  const only = () => last() && !tested();
  const [typed, setTyped] = createSignal("");
  const label = () => vault()?.label ?? "";
  const fits = () => typed().trim() === label().trim();
  return (
    <Dialog title={only() ? "This browser has the only key" : "Remove this device?"} alert onClose={p.onClose} footer={
      <>
        <button class="btn" classList={{ primary: only() && !kitKept() }} onClick={p.onClose}>Keep it</button>
        <Show when={only() && kitKept()}>
          <button class="btn primary" onClick={() => (p.onClose(), setPhase("kit"))}>Save and test the kit</button>
        </Show>
        <Show when={!only()}>
          <button class="btn danger" disabled={!fits()} onClick={() => void forgetDevice()}>Remove it</button>
        </Show>
      </>
    }>
      <Show when={!only()} fallback={
        <>
          <p>
            The recovery kit is not tested, and no other device has full access. Without this browser nobody could open the files again, so it cannot be removed now.
          </p>
          <Show when={!kitKept()}><p class="dim">Test a saved kit under Recovery first, or make a new one.</p></Show>
        </>
      }>
        <p>
          This browser forgets its keys. To open the vault here again, you join it from a device with full access.
          {last() ? " No other device has full access, so afterwards no device can be added to this vault, and with no device left only the recovery kit brings your files back." : " A browser cannot take itself off the list, so then remove it in Devices on a device with full access."}
        </p>
        <label class="field">
          <span>Type <b>{label()}</b> to remove it</span>
          <input class="input" autocomplete="off" spellcheck={false} value={typed()} onInput={(e) => setTyped(e.currentTarget.value)} />
        </label>
      </Show>
    </Dialog>
  );
}

/** Another device saw an end of the history that this one never got. Its
 *  owner gives the end here and decides. */
function Warned(p: { onClose: () => void }) {
  const [typed, setTyped] = createSignal("");
  const [error, setError] = createSignal("");
  const [lost, setLost] = createSignal<Head | null>(null);
  const [keep, setKeep] = createSignal<Head | null>(null);
  return (
    <Show when={lost() && keep()} fallback={
      <Dialog title="Another device warns" onClose={p.onClose}>
        <form class="section" onSubmit={async (e) => {
          e.preventDefault();
          const m = /(\d+)\D*\b([0-9a-f]{64})\b/i.exec(typed());
          if (!m) return void setError("Paste the revision and the whole digest.");
          try {
            const { ok } = await core.callWith("history");
            if (!ok.owner) throw new Error("Only a device with full access decides.");
            if (ok.kind !== "none") return void (p.onClose(), await decide());
            setKeep(ok.last);
            setLost({ revision: Number(m[1]), digest: m[2].toLowerCase() });
          } catch (x) {
            setError(plain(x));
          }
        }}>
          <p>The other device shows a line with a revision and a digest. Paste it here.</p>
          <label class="field">The end that the other device shows
            <input class="input mono" autocomplete="off" spellcheck={false} value={typed()} onInput={(e) => setTyped(e.currentTarget.value)} aria-invalid={!!error()} />
          </label>
          <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
          <footer>
            <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
            <button class="btn primary">Continue</button>
          </footer>
        </form>
      </Dialog>
    }>
      <Confirm keep={keep()!} confirm={`abandon ${lost()!.revision}`} abandon={[lost()!]} onClose={p.onClose} onDone={() => resolve(keep()!, `abandon ${lost()!.revision}`, lost()!)} />
    </Show>
  );
}

export function Settings(p: { onMenu: () => void }) {
  const [name, setName] = createSignal(vault()?.name ?? "");
  const [changing, setChanging] = createSignal(false);
  const [removing, setRemoving] = createSignal(false);
  const [warned, setWarned] = createSignal(false);
  const [cached, { refetch: again }] = createResource(cachedPreviews);
  const [service] = createResource(() => serviceBuild().catch(() => ""));
  void core.call("index").catch(() => {});
  /** How much of the content the search knows. */
  const contentWords = () => {
    const { coverage, waiting, reading, error } = indexing();
    const c = coverage?.content;
    return [
      c ? `The content of ${c.indexed} of ${c.covered} files is indexed.` : "",
      c?.cut ? `Of ${c.cut} of them only the beginning is.` : "",
      reading ? "The index is being read; the search goes on meanwhile." : "",
      waiting ? `${plural(waiting, "file waits", "files wait")} for a device that can read them. No browser does it.` : "",
      error,
    ].filter(Boolean).join(" ");
  };
  /** The builds of the page and of the service, where they are known. */
  const versions = () => {
    const short = (c: string) => (/^[0-9a-f]{12,}$/.test(c) ? c.slice(0, 12) : c === "unknown" ? "without a build name" : c);
    const [page, there] = [short(import.meta.env.DRIVE_COMMIT ?? ""), short(service.latest ?? "")];
    if (page && page === there) return page;
    return [page && `page ${page}`, there && `service ${there}`].filter(Boolean).join(", ") + (page && there && service.latest !== "unknown" ? ". Reload the page to get the present one." : "");
  };
  return (
    <Page title="Settings" onMenu={p.onMenu}>
      <Show when={vault()?.owner} fallback={<p class="dim">{SHARED ? "The owner names this folder and keeps its recovery key." : "A device with full access keeps the recovery kit and the name of this vault."}</p>}>
        <Show when={!SHARED}><Recovery /></Show>
        <section class="section">
          <h2>{SHARED ? "Shared folder" : "Vault"}</h2>
          <form class="inline" onSubmit={async (e) => {
            e.preventDefault();
            await attempt(async () => { await change("nameVault", { name: name() }); say("The vault has its new name on every device."); });
          }}>
            <label class="field">Name of the vault
              <input class="input" value={name()} placeholder="My files" autocomplete="off" onInput={(e) => setName(e.currentTarget.value)} />
            </label>
            <button class="btn low" disabled={offline() || !name().trim() || name().trim() === vault()?.name}>Save</button>
          </form>
          <ul class="table">
            <Show when={!SHARED && vault()?.ownerDevices === 1}>
              <Setting title={<span class="stalled">Only this browser has full access</span>}
                text="A browser loses its keys when its data is cleared. Then no device can be added or removed any more. Give a second device of yours full access.">
                <button class="btn" onClick={() => go("devices")}>Open Devices</button>
              </Setting>
            </Show>
            <Setting title="Another device warns about the history" text="A device that saw more of the history than the service has now cannot go on by itself. Decide here which end the vault keeps.">
              <button class="btn" disabled={offline()} onClick={() => setWarned(true)}>Decide</button>
            </Setting>
          </ul>
        </section>
      </Show>
      <section class="section">
        <h2>This browser</h2>
        <ul class="table">
          <Show when={!temporary()} fallback={
            <Setting title="This browser is temporary" text="It keeps nothing. When you close the tab or the vault, it forgets the vault and signs out.">
              <button class="btn" onClick={close}>Close the vault</button>
            </Setting>
          }>
          <Show when={persistent() === false}>
            <Setting title={<span class="stalled">This browser may delete its keys when space is short</span>}
              text={vault()?.owner
                ? "It did not promise to keep them. Pair a second device and keep a tested recovery kit, so that you never depend on this browser."
                : "It did not promise to keep them. If that happens, pair this browser again from a device with full access."}>
              <button class="btn" onClick={() => go("devices")}>Show devices</button>
            </Setting>
          </Show>
          <Show when={!SHARED}>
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
          </Show>
          <Setting title="Account" text="Signing out locks the vault. The keys stay protected in this browser.">
            <button class="btn" onClick={() => void signOut()}>Sign out</button>
          </Setting>
          <Setting title="Search in the content of files" text={contentWords()}>
            <button class="btn" disabled={offline() || indexing().reading} onClick={() => void attempt(async () => { await rebuildIndex(); say("The index is being built. The search goes on meanwhile."); })}>Build the index again</button>
          </Setting>
          <Show when={cached.latest?.count}>
            <Setting title="Cached previews" text={`${size(cached.latest!.bytes)} in this browser, encrypted. They load again when you look at them.`}>
              <button class="btn" onClick={() => void attempt(async () => { await clearPreviews(); await again(); say("The cached previews are cleared."); })}>Clear cached previews</button>
            </Setting>
          </Show>
          <Setting title="Remove this device" text="The browser forgets its keys. To come back you join the vault again from another device.">
            <button class="btn danger" onClick={() => setRemoving(true)}>Remove</button>
          </Setting>
          </Show>
        </ul>
      </section>
      <Show when={!SHARED}><AccountSetting /></Show>
      <section class="section">
        <h2>About</h2>
        <dl class="facts">
          <dt>Vault</dt><dd class="mono">{vault()?.vaultId}</dd>
          <dt>This device</dt><dd>{vault()?.label}</dd>
          <dt>Verified history</dt><dd>Revision {vault()?.head}, {when(verifiedAt() * 1000)}</dd>
          <Show when={vault()?.witnesses}><dt>Freshness</dt><dd>{plural(vault()!.witnesses, "witness key")} pinned</dd></Show>
          <Show when={versions()}><dt>Built from</dt><dd>{versions()}</dd></Show>
          <dt>Protocol</dt><dd>Version 1, not externally reviewed. Keep another copy of files you cannot replace.</dd>
        </dl>
      </section>
      <Show when={changing()}><NewPassphrase onClose={() => setChanging(false)} /></Show>
      <Show when={warned()}><Warned onClose={() => setWarned(false)} /></Show>
      <Show when={removing()}>
        <RemoveDevice onClose={() => setRemoving(false)} />
      </Show>
    </Page>
  );
}
