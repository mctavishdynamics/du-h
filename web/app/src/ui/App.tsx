// The frame: the bar at the foot with the places, banners, the surfaces and the shared dialogs.

import { createEffect, createSignal, ErrorBoundary, For, Match, on, onCleanup, onMount, Show, Switch } from "solid-js";
import type { Entry } from "../core/types";
import { Files } from "./Files";
import { fetchMoves, fetchTroubled } from "./FromLink";
import { Console, CONSOLE } from "./Console";
import { Launch } from "./Launch";
import { Devices, Page, Settings, Storage, Transfers } from "./Pages";
import { Trash } from "./Trash";
import { Asks } from "./intake";
import { inOrder } from "./Layout";
import { Picture } from "./Picture";
import { coarse, Icon, IconButton, Menu, Name, narrow, type Choice } from "./parts";
import {
  active, announced, asks, attempt, close, core, coverage, decide, expired, firstSight, folderId, gathering, go, interrupted, jobs, leave, limit, lock, look, messages, offline, openFolder, phase, refresh,
  refreshedAt, security, setFirstSight, signInAgain, slow, start, storing, takeBack, temporary, unsay, vault, view, type Message, type View,
} from "./store";
import { plural, size, time } from "./format";
import { SHARED } from "../core/place";
import { Frames, Moves, People, SharedList, Telling, Told } from "./Shares";
import { rows, show, shown } from "./shares";
import { closeRun, run, stopVerifying } from "./verifying";

/** What needs the owner and has no other place, the most urgent one first. */
interface Need { id: View; label: string }
const needs = (): Need[] => {
  const v = vault();
  if (!v) return [];
  const u = coverage()?.usage;
  const filled = u && u.quotaBytes ? (u.usedBytes + u.reservedBytes) / u.quotaBytes : 0;
  const tested = v.recovery === "recovery-ready";
  return [
    ...(asks().length ? [{ id: "devices" as View, label: asks().length === 1 ? "A device asks to join" : `${asks().length} devices ask to join` }] : []),
    ...(!SHARED && v.owner && !tested ? [{ id: "settings" as View, label: "Recovery kit not tested" }] : []),
    ...(filled >= 0.8 ? [{ id: "storage" as View, label: `${Math.floor(filled * 100)}% of the space used` }] : []),
    ...(!SHARED && v.ownerDevices === 1 && (!v.owner || tested) ? [{ id: "devices" as View, label: "One device with full access" }] : []),
  ];
};
const shut = () => (temporary() ? close() : leave(lock));

const TABS: { view: View; icon: string; label: string }[] = [
  { view: "files", icon: "folder", label: "Files" },
  { view: "recent", icon: "recent", label: "Recent" },
  { view: "shared", icon: "people", label: "Shared" },
  { view: "trash", icon: "trash", label: "Trash" },
];

/** The first items of a place that is not open, over its tab. */
interface Peek { view: View; left: number; items: Entry[]; count: number; open: (e: Entry) => void }
const bareEntry = (e: { id: string; name: string; kind: "folder" | "file"; version?: string | null; media?: string | null }): Entry =>
  ({ version: null, media: null, revision: 0, versions: 1, similar: false, conflict: false, ...e });
async function lookInto(to: View): Promise<Omit<Peek, "left" | "view"> | null> {
  if (to === "shared") {
    const l = rows().map((r) => bareEntry({ id: r.vaultId, name: r.name, kind: "folder" }));
    return { items: l.slice(0, 4), count: l.length, open: (e) => (SHARED === e.id ? go("files") : show(e.id)) };
  }
  if (to === "files") {
    const l = inOrder((await look(vault()!.root))?.entries ?? [], { by: "name", down: false });
    return { items: l.slice(0, 4), count: l.length, open: (e) => void (e.kind === "folder" ? openFolder(e.id) : openFolder(vault()!.root, e.id)) };
  }
  if (to === "recent") {
    const { entries } = (await core.call("recent")) as { entries: Entry[] };
    return { items: entries.slice(0, 4), count: entries.length, open: (e) => void openFolder(e.parent!, e.id) };
  }
  const { items } = (await core.call("trashList")) as { items: Entry[] };
  return { items: items.slice(0, 4).map(bareEntry), count: items.length, open: () => go("trash") };
}

function Tabs() {
  const [peek, setPeek] = createSignal<Peek | null>(null);
  let timer = 0;
  let turn = 0;
  const later = (ms: number, f: () => void) => (clearTimeout(timer), (timer = window.setTimeout(f, ms)));
  const away = () => (turn++, later(140, () => setPeek(null)));
  const near = (to: View, tab: HTMLElement) => {
    if (coarse() || narrow() || view() === to) return away();
    later(peek() ? 60 : 280, async () => {
      const mine = ++turn;
      const l = await lookInto(to).catch(() => null);
      if (mine === turn && l && vault()) setPeek({ view: to, left: Math.max(12, tab.getBoundingClientRect().left), ...l });
    });
  };
  const gone = () => (clearTimeout(timer), turn++, setPeek(null));
  createEffect(on([view, folderId], gone));
  const esc = (e: KeyboardEvent) => e.key === "Escape" && gone();
  addEventListener("keydown", esc);
  onCleanup(() => (removeEventListener("keydown", esc), clearTimeout(timer)));
  return (
    <>
      <div class="tabs">
        <For each={TABS}>
          {(t) => (
            <button class="tab" classList={{ peeking: peek()?.view === t.view }} aria-current={view() === t.view ? "page" : undefined}
              onClick={() => (gone(), t.view === "files" && view() === "files" ? void openFolder(vault()!.root) : go(t.view))}
              onPointerEnter={(e) => near(t.view, e.currentTarget)} onPointerLeave={away}>
              <i class="bg" /><i class="lamp" /><Icon name={t.icon} /><span class="word" data-word={t.label}>{t.label}</span>
            </button>
          )}
        </For>
        <Show when={narrow()}>
          <Menu label="More" items={more()} onSelect={(id) => (id === "lock" ? shut() : id === "help" ? void open("/help.html", "_blank", "noopener") : go(id.replace(/^need-/, "") as View))} trigger={(t) => (
            <button {...t} class="tab" aria-current={!TABS.some((x) => x.view === view()) ? "page" : undefined}>
              <Icon name="more" /><span class="word" data-word="More">More</span>
              <Show when={needs().length || troubled()}><i class="lamp-of asks" role="img" aria-label="Something needs you" /></Show>
            </button>
          )} />
        </Show>
      </div>
      <Show when={peek()}>
        {(k) => (
          <div class="look-into" style={{ left: `${k().left}px` }} onPointerEnter={() => clearTimeout(timer)} onPointerLeave={away}>
            <div>
              <header><b>{TABS.find((t) => t.view === k().view)!.label}</b><span>{plural(k().count, "item")}</span></header>
              <Show when={k().items.length} fallback={<p>Nothing here.</p>}>
                <ul>
                  <For each={k().items}>
                    {(e) => <li><button class="tile" title={e.name} onClick={() => (k().open(e), gone())}><div class="pic"><Picture entry={e} role="thumbnail" /></div><div class="name"><Name text={e.name} /></div></button></li>}
                  </For>
                </ul>
              </Show>
            </div>
          </div>
        )}
      </Show>
    </>
  );
}
const troubled = () => Object.values(jobs).filter((j) => ["blocked", "failed"].includes(j.state)).length + fetchTroubled();
const more = (): Choice[] => [
  ...needs().map((n) => ({ id: `need-${n.id}`, label: n.label, icon: "warn" })),
  { id: "transfers", label: troubled() ? `Transfers, ${troubled()} need you` : "Transfers", icon: "transfers", rule: needs().length > 0 },
  { id: "settings", label: "Settings", icon: "settings" },
  { id: "devices", label: "Devices", icon: "devices" },
  ...(vault()?.owner ? [{ id: "storage", label: "Storage and copies", icon: "storage" }] : []),
  ...(SHARED ? [{ id: "people", label: "People", icon: "people" }] : []),
  { id: "help", label: "Help", icon: "help" },
  { id: "lock", label: temporary() ? "Close the vault" : "Lock", icon: "lock", rule: true },
];

/** What moves, in the bar at the foot from the first moment of it. */
function Moving() {
  const list = (): { name: string; size: number; done: number }[] => [
    ...active().filter((j) => j.state !== "blocked"),
    ...fetchMoves().map((f) => ({ name: f.name ?? "A download from the web", size: f.size, done: Math.min(f.size, f.bytes) })),
  ];
  const total = () => list().reduce((n, j) => n + j.size, 0);
  const done = () => list().reduce((n, j) => n + j.done, 0);
  const share = () => (total() ? Math.min(1, done() / total()) : 0);
  const first = () => gathering()[0];
  const word = () => (troubled() ? `${troubled()} ${troubled() === 1 ? "needs" : "need"} you` : interrupted().length ? `${interrupted().length} to resume` : "Transfers");
  /** What was chosen or dropped and is still read. */
  const reads = () => {
    const g = first()!;
    return g.files || g.folders ? `Preparing ${plural(g.files, "file")}${g.folders ? ` in ${plural(g.folders, "folder")}, ${g.made} ready` : ""}` : "Reading what you chose";
  };
  const moves = () => list().length > 0;
  const label = () => (troubled() || interrupted().length ? `Transfers, ${word()}` : "Transfers");
  const Said = () => (
    <>
      <Show when={troubled() || interrupted().length} fallback={<Icon name="transfers" />}><i class="lamp" /></Show>
      {word()}
    </>
  );
  return (
    <>
      <Show when={troubled() && (first() || list().length)}>
        <button class="flat fixed" aria-label={label()} onClick={() => go("transfers")}><Said /></button>
      </Show>
      {/* One button for as long as nothing is read: a press counts also while what it says changes. */}
      <Show when={first()} fallback={
        <button class="flat" classList={{ tray: moves(), fixed: !moves(), "quiet-lamp": !moves() && !troubled() }} title={moves() && limit() ? `Limited to ${size(limit())}/s` : undefined}
          aria-label={moves() ? `Transfers, ${list().length} active` : label()} aria-current={view() === "transfers" ? "page" : undefined} onClick={() => go("transfers")}>
          <Show when={moves()} fallback={<Said />}>
            <span class="cut">{list().length === 1 ? list()[0].name : plural(list().length, "transfer")}</span>
            <span class="small">{size(done())} of {size(total())}</span>
            <span class="progress" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(100 * share())} aria-label="Transfers"><i style={{ transform: `scaleX(${share()})` }} /></span>
          </Show>
        </button>
      }>
        <section class="flat tray" aria-label="Preparing">
          <span class="cut" role="status">
            <button class="name-link cut" aria-label={`Transfers. ${reads()}`} onClick={() => go("transfers")}>{reads()}</button>
          </span>
          <button class="btn" onClick={() => first()!.stop()}>Stop</button>
        </section>
      </Show>
    </>
  );
}

function Foot() {
  const usage = () => coverage()?.usage;
  const taken = () => (usage() ? usage()!.usedBytes + usage()!.reservedBytes : 0);
  const Room = () => (
    <>
      <Show when={usage()!.quotaBytes}>
        <span class="progress gauge" classList={{ tight: taken() / usage()!.quotaBytes >= 0.8 }} aria-hidden="true"><i style={{ transform: `scaleX(${Math.min(1, taken() / usage()!.quotaBytes)})` }} /></span>
      </Show>
      {size(taken())}{usage()!.quotaBytes ? ` of ${size(usage()!.quotaBytes)}` : ""} used
    </>
  );
  return (
    <nav class="foot" aria-label="Vault">
      <Tabs />
      <div class="stat">
        <Show when={needs().length === 1}>
          <button class="flat" onClick={() => go(needs()[0].id)}><i class="lamp" /><span class="cut">{needs()[0].label}</span></button>
        </Show>
        <Show when={needs().length > 1}>
          <Menu label="What needs you" items={needs().map((n, i) => ({ id: `${n.id} ${i}`, label: n.label, icon: "warn" }))} onSelect={(id) => go(id.split(" ")[0] as View)} trigger={(t) => (
            <button {...t} class="flat"><i class="lamp" /><span class="cut">{needs()[0].label}</span><span>+{needs().length - 1}</span></button>
          )} />
        </Show>
        <Moving />
        <Show when={usage()}>
          <Show when={vault()!.owner} fallback={<span class="flat fixed room"><Room /></span>}>
            <button class="flat fixed room" title="Storage and copies" aria-current={view() === "storage" ? "page" : undefined} onClick={() => go("storage")}><Room /></button>
          </Show>
        </Show>
        <button class="flat fixed" aria-current={["settings", "devices", "people"].includes(view()) ? "page" : undefined} onClick={() => go("settings")}><Icon name="settings" />Settings</button>
        <button class="flat fixed" onClick={shut}><Icon name="lock" />{temporary() ? "Close the vault" : "Lock"}</button>
      </div>
    </nav>
  );
}

/** Problems stay on the first view, each with its cause and its action. */
function Banners() {
  const failing = () => coverage()?.targets.find((t) => t.lastError && t.lag > 0);
  return (
    <>
      <Moves />
      <Show when={security()}>
        <div class="banner security" role="alert">
          <Icon name="warn" />
          <div class="grow">
            <b>Security warning.</b> {security().replace(/^security warning: /, "").replace(/^./, (c) => c.toUpperCase())}. Do not trust this service until you
            know why; your verified history stays as it was.
          </div>
          <button class="btn" onClick={() => void attempt(async () => { if (!(await decide())) await refresh(); })}>Show it</button>
        </div>
      </Show>
      <Show when={expired()}>
        <div class="banner">
          <Icon name="warn" />
          <span class="grow">The account session ended. Sign in again in a new tab; the vault stays open here, and uploads go on after it.</span>
          <button class="btn" onClick={signInAgain}>
            Sign in again
          </button>
        </div>
      </Show>
      <Show when={asks().length && view() !== "devices"}>
        <div class="banner" role="status">
          <Icon name="devices" />
          <span class="grow">{asks().length === 1 ? "A new device asks" : `${asks().length} new devices ask`} to open this vault. If you did not start this, reject it.</span>
          <button class="btn" onClick={() => go("devices")}>Show the request</button>
        </div>
      </Show>
      <Show when={offline() && !expired()}>
        <div class="banner" role="status">
          <Icon name="warn" />
          <span class="grow">The service is unreachable. This list is from {time(refreshedAt())}; you can change files again when it answers.</span>
          <button class="btn" onClick={() => void refresh()}>
            Try now
          </button>
        </div>
      </Show>
      <Show when={storing() && !offline() && !expired()}>
        <div class="banner" role="status">
          <Icon name="warn" />
          <span class="grow">The service has your last change and is still storing it. You can look at everything; the next change waits.</span>
        </div>
      </Show>
      <Show when={slow() && !offline() && !expired()}>
        <div class="banner" role="status">
          <Icon name="warn" />
          <span class="grow">The service is slow to answer. What you open may take a moment.</span>
        </div>
      </Show>
      <Show when={failing()}>
        {(t) => (
          <div class="banner">
            <Icon name="warn" />
            <span class="grow">
              Copying to {t().targetId} fails: {t().lastError}. New files there are {plural(t().lag, "revision")} behind.
            </span>
            <Show when={vault()?.owner}>
              <button class="btn" onClick={() => go("storage")}>
                Show copies
              </button>
            </Show>
          </div>
        )}
      </Show>
    </>
  );
}

/** The check of every unverified file: what it reads, and what it found. */
function Verifying() {
  const words = () => {
    const r = run()!;
    if (!r.all) return "Looking for files that are not verified.";
    return `${r.waits ? "Verifying waits for the connection" : `Verifying ${r.path}`}. ${r.checked} of ${plural(r.all, "file")} checked${r.failed.length ? `, ${r.failed.length} did not verify` : ""}.`;
  };
  return (
    <Show when={run()}>
      {(r) => (
        <Show when={r().over} fallback={
          <div class="banner verifying quiet">
            <Icon name="check" />
            <span class="grow cut" title={r().path}>{words()}</span>
            <button class="btn" aria-label="Stop verifying" onClick={stopVerifying}>Stop</button>
          </div>
        }>
          <div class="banner verifying" role="alert">
            <Icon name="warn" />
            <div class="grow">
              <b>{r().end}</b>
              <ul>{r().failed.map((f) => <li>{f.path}: {f.why}.</li>)}</ul>
            </div>
            <button class="btn" onClick={closeRun}>Close</button>
          </div>
        </Show>
      )}
    </Show>
  );
}

/** What a browser that joined says once. */
function Lines() {
  return (
    <Show when={firstSight()}>
      {(f) => (
        <div class="banner quiet" role="status">
          <Icon name="devices" />
          <span class="grow">{f().text} That state is revision {f().head}. To compare it, look at the verified history in the settings of another device.</span>
          <button class="btn" onClick={() => setFirstSight(null)}>OK</button>
        </div>
      )}
    </Show>
  );
}

/** A file that is dropped where nothing takes it would open in this tab,
 *  which locks the vault. */
function refuseDrops(e: DragEvent) {
  if (e.defaultPrevented || !e.dataTransfer?.types.includes("Files")) return;
  e.preventDefault();
  e.dataTransfer.dropEffect = "none";
}
for (const t of ["dragover", "drop"] as const) addEventListener(t, refuseDrops);

function Frame() {
  const key = (e: KeyboardEvent) => {
    // In a field the browser has its own.
    if (e.key.toLowerCase() !== "z" || !(e.ctrlKey || e.metaKey) || e.shiftKey || (e.target as Element).closest?.("input, textarea, [role=dialog]")) return;
    e.preventDefault();
    void takeBack();
  };
  addEventListener("keydown", key);
  onCleanup(() => removeEventListener("keydown", key));
  return (
    <div class="frame">
      <main class="main">
        <Banners />
        <Verifying />
        <Switch>
          <Match when={view() === "files"}><Lines /><Files /></Match>
          <Match when={view() === "recent"}><Files recent /></Match>
          <Match when={view() === "shared"}><Page title="Shared" alone><SharedList /></Page></Match>
          <Match when={view() === "transfers"}><Transfers /></Match>
          <Match when={view() === "trash"}><Trash /></Match>
          <Match when={view() === "devices"}><Devices /></Match>
          <Match when={view() === "people"}><Page title="People"><People /></Page></Match>
          <Match when={view() === "storage"}><Storage /></Match>
          <Match when={view() === "settings"}><Settings /></Match>
        </Switch>
      </main>
      <Foot />
      <Asks />
      <Telling />
      <Show when={SHARED}><Told /></Show>
    </div>
  );
}

/** A fault of the page itself. */
function Broken(p: { error: unknown }) {
  return (
    <main class="gate">
      <div class="card" role="alert">
        <h1>Something went wrong in this page</h1>
        <p>Your files are not affected. After a reload, Transfers lists the uploads that did not complete.</p>
        <details class="small dim"><summary>Details</summary><p class="mono">{String((p.error as Error)?.message ?? p.error)}</p></details>
        <div class="actions"><button class="btn primary" onClick={() => location.reload()}>Reload</button></div>
      </div>
    </main>
  );
}

/** One message. Its time stops while the pointer or the focus is on it. */
function Note(p: { m: Message }) {
  let left = p.m.error ? Infinity : p.m.undo ? 8000 : 5000;
  let from = 0;
  let timer = 0;
  const run = () => {
    from = performance.now();
    if (left < Infinity) timer = window.setTimeout(() => unsay(p.m.id), left);
  };
  const hold = () => {
    clearTimeout(timer);
    left = Math.max(1500, left - (performance.now() - from));
  };
  onMount(run);
  onCleanup(() => clearTimeout(timer));
  return (
    <div class="toast" classList={{ bad: p.m.error }} onPointerEnter={hold} onPointerLeave={run} onFocusIn={hold} onFocusOut={run}>
      <span class="grow">{p.m.text}</span>
      <Show when={p.m.undo}>
        <button class="btn" onClick={() => void takeBack(p.m.id)}>Undo</button>
      </Show>
      <Show when={p.m.error}>
        <IconButton icon="close" label="Close the message" onClick={() => unsay(p.m.id)} />
      </Show>
    </div>
  );
}

/** Screen readers hear a change of a region that was there before. */
function Messages() {
  const last = (error: boolean) => messages().filter((m) => !!m.error === error).at(-1)?.text ?? "";
  return (
    <>
      <div class="sr" role="status">{last(false)}</div>
      <div class="sr" role="alert">{last(true)}</div>
      <div class="toasts" role="region" aria-label="Messages"><For each={messages()}>{(m) => <Note m={m} />}</For></div>
    </>
  );
}

const TITLES: Record<View, string> = {
  files: "Files", recent: "Recent", shared: "Shared", transfers: "Transfers", trash: "Trash", devices: "Devices", people: "People", storage: "Storage and copies", settings: "Settings",
};

export function App() {
  return <Show when={CONSOLE} fallback={<Drive />}><Console /></Show>;
}

function Drive() {
  onMount(() => void start());
  // The browser keeps titles in its history, so no name of the vault or of
  // a file is in them.
  createEffect(() => (document.title = phase() === "open" ? `${TITLES[view()]} - Drive` : "Drive"));
  return (
    <>
      <ErrorBoundary fallback={(e) => <Broken error={e} />}>
        {/* Behind a shared folder the own files stay as they are. */}
        <div class="as-is-page" inert={shown() !== null}>
          <Show when={phase() === "open" && vault()} fallback={<Launch />}>
            <Frame />
          </Show>
        </div>
        <Show when={!SHARED}><Frames /></Show>
      </ErrorBoundary>
      <div class="sr" aria-live="polite">{announced()}</div>
      <Messages />
    </>
  );
}
