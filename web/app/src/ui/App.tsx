// The frame: sidebar, banners, the surfaces and the shared dialogs.

import { createEffect, createMemo, createResource, createSignal, ErrorBoundary, For, Match, onCleanup, onMount, Show, Switch } from "solid-js";
import { Files } from "./Files";
import { Console, CONSOLE } from "./Console";
import { Launch } from "./Launch";
import { Devices, Settings, Storage, Transfers, Trash } from "./Pages";
import { Asks } from "./intake";
import { Icon, IconButton } from "./parts";
import {
  active, announced, asks, attempt, close, core, coverage, decide, epoch, expired, firstSight, folderId, gathering, go, interrupted, jobs, leave, limit, lock, offline, openFolder, messages, phase, refresh,
  refreshedAt, security, setFirstSight, signInAgain, slow, start, storing, temporary, title, unsay, vault, view, type Message, type View,
} from "./store";
import { plural, size, time } from "./format";
import { SHARED } from "../core/place";
import { Back, Frames, Moves, People, SharedList, Telling, Told } from "./Shares";
import { shown } from "./shares";
import { Page } from "./Pages";

interface Dir {
  id: string;
  name: string;
  parent: string | null;
}

function Tree(p: { onGo: () => void }) {
  const [dirs] = createResource(
    () => vault() !== null && epoch() + 1,
    async () => ((await core.call("folders").catch(() => ({ folders: [] }))) as { folders: Dir[] }).folders,
  );
  const [open, setOpen] = createSignal<Set<string>>(new Set());
  const kids = createMemo(() => {
    const m = new Map<string, Dir[]>();
    for (const d of dirs.latest ?? []) if (d.parent) m.set(d.parent, [...(m.get(d.parent) ?? []), d]);
    return m;
  });
  const flip = (id: string) =>
    setOpen((s) => {
      const n = new Set(s);
      if (!n.delete(id)) n.add(id);
      return n;
    });
  const Branch = (b: { parent: string; depth: number }) => (
    <For each={kids().get(b.parent)}>
      {(d) => (
        <li>
          <div class="nav" style={{ "--depth": String(b.depth) }} aria-current={view() === "files" && folderId() === d.id ? "page" : undefined}>
            <Show when={kids().has(d.id)} fallback={<span class="twist" />}>
              <button class="twist" aria-expanded={open().has(d.id)} aria-label={`Folders in ${d.name}`} onClick={() => flip(d.id)}>
                <Icon name="right" />
              </button>
            </Show>
            <button class="nav grow cut" title={d.name} onClick={() => (void openFolder(d.id), p.onGo())}>
              <Icon name="folder" />
              <span class="cut">{d.name}</span>
            </button>
          </div>
          <Show when={open().has(d.id)}>
            <ul>
              <Branch parent={d.id} depth={b.depth + 1} />
            </ul>
          </Show>
        </li>
      )}
    </For>
  );
  return (
    <ul>
      <Branch parent={vault()!.root} depth={0} />
    </ul>
  );
}

function Sidebar(p: { open: boolean; onGo: () => void }) {
  const to = (v: View) => (go(v), p.onGo());
  /** How much of the quota is taken, from 0 to 1. */
  const filled = () => {
    const u = coverage()?.usage;
    return u && u.quotaBytes ? (u.usedBytes + u.reservedBytes) / u.quotaBytes : undefined;
  };
  const stalled = () => Object.values(jobs).filter((j) => ["blocked", "failed"].includes(j.state)).length;
  const Item = (i: { view: View; icon: string; label: string; count?: string }) => (
    <button class="nav" aria-label={i.count ? `${i.label}, ${i.count}` : i.label} aria-current={view() === i.view ? "page" : undefined} onClick={() => to(i.view)}>
      <Icon name={i.icon} />
      {i.label}
      <Show when={i.count}>
        <span class="count">{i.count}</span>
      </Show>
    </button>
  );
  let tree: HTMLDivElement | undefined;
  /** The folders change on their own. While the pointer is on the entries below
   *  them, the tree keeps its height, so that no entry moves under a click. */
  const [held, setHeld] = createSignal<number>();
  return (
    <nav class={`sidebar ${p.open ? "open" : ""}`} aria-label="Vault">
      <Show when={SHARED}><Back /></Show>
      <button class="nav vault" aria-current={view() === "files" && folderId() === vault()!.root ? "page" : undefined} onClick={() => (void openFolder(vault()!.root), p.onGo())}>
        <Icon name="vault" />
        <span class="cut" title={title()}>{title()}</span>
      </button>
      <Show when={!SHARED && vault()!.owner && vault()!.recovery !== "recovery-ready"}>
        <button class="nav stalled" onClick={() => to("settings")}>
          <Icon name="warn" />
          Recovery kit not tested
        </button>
      </Show>
      <Show when={!SHARED && vault()!.ownerDevices === 1 && (!vault()!.owner || vault()!.recovery === "recovery-ready")}>
        <button class="nav" classList={{ stalled: vault()!.owner }} onClick={() => to("devices")}>
          <Icon name="warn" />
          One device with full access
        </button>
      </Show>
      <div class="tree" ref={tree} style={held() === undefined ? {} : { flex: `0 0 ${held()}px` }}>
        <Tree onGo={p.onGo} />
      </div>
      <div class="below" onPointerEnter={() => setHeld(tree!.getBoundingClientRect().height)} onPointerLeave={() => setHeld(undefined)}>
        <Item view="recent" icon="recent" label="Recent" />
        <Item
          view="transfers"
          icon="transfers"
          label="Transfers"
          count={stalled() ? `${stalled()} need you` : active().length ? `${active().length} active` : interrupted().length ? `${interrupted().length} to resume` : ""}
        />
        <Item view="trash" icon="trash" label="Trash" />
        <SharedList onGo={p.onGo} />
        <div class="foot" />
        <Show when={(filled() ?? 0) >= 0.8}>
          <button class="nav stalled" onClick={() => to("storage")}>
            <Icon name="warn" />
            {Math.floor(filled()! * 100)}% of the space used
          </button>
        </Show>
        <Show when={vault()!.owner}>
          <Item view="storage" icon="storage" label="Storage and copies" />
        </Show>
        <Show when={SHARED}><Item view="people" icon="people" label="People" /></Show>
        <Item view="devices" icon="devices" label="Devices" count={asks().length ? `${asks().length} waiting` : ""} />
        <Item view="settings" icon="settings" label="Settings" />
        <a class="nav" href="/help.html" target="_blank" rel="noopener">
          <Icon name="help" />
          Help
        </a>
        <button class="nav" onClick={() => (temporary() ? close() : leave(lock))}>
          <Icon name="lock" />
          {temporary() ? "Close the vault" : "Lock"}
        </button>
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

/** The quiet lines above the files: what a browser that joined says once, and
 *  that nobody else could administer the vault. */
function Lines() {
  const at = () => `one-owner-${vault()!.vaultId}`;
  const [away, setAway] = createSignal(!!localStorage.getItem(at()));
  // Should the vault come back to one owner device, that is news again.
  createEffect(() => vault() && vault()!.ownerDevices > 1 && (localStorage.removeItem(at()), setAway(false)));
  return (
    <>
      <Show when={firstSight()}>
        {(f) => (
          <div class="banner quiet" role="status">
            <Icon name="devices" />
            <span class="grow">{f().text} That state is revision {f().head}. To compare it, look at the verified history in the settings of another device.</span>
            <button class="btn" onClick={() => setFirstSight(null)}>OK</button>
          </div>
        )}
      </Show>
      <Show when={!SHARED && vault()!.owner && vault()!.ownerDevices === 1 && !away()}>
        <div class="banner quiet">
          <Icon name="devices" />
          <span class="grow">Only this browser can add or remove devices, and a browser can lose its keys. <button class="name-link" onClick={() => go("devices")}>Give another device full access</button></span>
          <IconButton icon="close" label="Put this line away" onClick={() => (localStorage.setItem(at(), "1"), setAway(true))} />
        </div>
      </Show>
    </>
  );
}

/** The compact tray while something moves. */
function Tray() {
  const list = active;
  const total = () => list().reduce((n, j) => n + j.size, 0);
  const done = () => list().reduce((n, j) => n + j.done, 0);
  const first = () => gathering()[0];
  return (
    <>
    <Show when={first()}>
      <section class="tray" aria-label="Preparing">
        <div class="line">
          <span class="grow" role="status">
            {first()!.files || first()!.folders
              ? `Preparing ${plural(first()!.files, "file")}${first()!.folders ? ` in ${plural(first()!.folders, "folder")}` : ""}`
              : "Reading what you chose"}
          </span>
          <button class="btn quiet" onClick={() => first()!.stop()}>Stop</button>
        </div>
        <Show when={first()!.folders}>
          <span class="small dim">{first()!.made} of {plural(first()!.folders, "folder")} ready</span>
        </Show>
      </section>
    </Show>
    <Show when={!first() && list().length && view() !== "transfers"}>
      <section class="tray" aria-label="Transfers">
        <div class="line">
          <span class="grow cut">{list().length === 1 ? list()[0].name : plural(list().length, "transfer")}</span>
          <button class="btn quiet" onClick={() => go("transfers")}>
            Show
          </button>
        </div>
        <div class="progress" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow={total() ? Math.round((100 * done()) / total()) : 0} aria-label="Transfers">
          <i style={{ transform: `scaleX(${total() ? done() / total() : 0})` }} />
        </div>
        <span class="small dim">
          {size(done())} of {size(total())}{limit() ? `, limited to ${size(limit())}/s` : ""}
        </span>
      </section>
    </Show>
    </>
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
  const [open, setOpen] = createSignal(false);
  const key = (e: KeyboardEvent) => {
    if (e.key === "Escape") setOpen(false);
    // Undo while its message shows; in a field the browser has its own.
    if (e.key.toLowerCase() !== "z" || !(e.ctrlKey || e.metaKey) || e.shiftKey || (e.target as Element).closest?.("input, textarea, [role=dialog]")) return;
    const last = messages().filter((m) => m.undo).at(-1);
    if (!last) return;
    e.preventDefault();
    unsay(last.id);
    last.undo!();
  };
  addEventListener("keydown", key);
  onCleanup(() => removeEventListener("keydown", key));
  return (
    <div class="frame">
      <Show when={open()}>
        <div class="shade" onClick={() => setOpen(false)} />
      </Show>
      <Sidebar open={open()} onGo={() => setOpen(false)} />
      <main class="main">
        <Banners />
        <Switch>
          <Match when={view() === "files"}>
            <Lines />
            <Files onMenu={() => setOpen((o) => !o)} />
          </Match>
          <Match when={view() === "recent"}>
            <Files recent onMenu={() => setOpen((o) => !o)} />
          </Match>
          <Match when={view() === "transfers"}>
            <Transfers onMenu={() => setOpen((o) => !o)} />
          </Match>
          <Match when={view() === "trash"}>
            <Trash onMenu={() => setOpen((o) => !o)} />
          </Match>
          <Match when={view() === "devices"}>
            <Devices onMenu={() => setOpen((o) => !o)} />
          </Match>
          <Match when={view() === "people"}>
            <Page title="People" onMenu={() => setOpen((o) => !o)}><People /></Page>
          </Match>
          <Match when={view() === "storage"}>
            <Storage onMenu={() => setOpen((o) => !o)} />
          </Match>
          <Match when={view() === "settings"}>
            <Settings onMenu={() => setOpen((o) => !o)} />
          </Match>
        </Switch>
      </main>
      <Tray />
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
        <button class="btn" onClick={() => (unsay(p.m.id), p.m.undo!())}>Undo</button>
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
      <div class="toasts"><For each={messages()}>{(m) => <Note m={m} />}</For></div>
    </>
  );
}

const TITLES: Record<View, string> = {
  files: "Files", recent: "Recent", transfers: "Transfers", trash: "Trash", devices: "Devices", people: "People", storage: "Storage and copies", settings: "Settings",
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
