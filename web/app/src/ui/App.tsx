// The frame: sidebar, banners, the surfaces and the shared dialogs.

import { createEffect, createMemo, createResource, createSignal, ErrorBoundary, For, Match, onCleanup, onMount, Show, Switch } from "solid-js";
import { Files } from "./Files";
import { Launch } from "./Launch";
import { Devices, Settings, Storage, Transfers, Trash } from "./Pages";
import { Asks } from "./intake";
import { Icon } from "./parts";
import {
  active, announced, core, coverage, epoch, expired, folderId, gathering, go, interrupted, jobs, leave, limit, lock, offline, openFolder, phase, refresh,
  refreshedAt, security, signIn, slow, start, title, toast, setToast, vault, view, type View,
} from "./store";
import { plural, size, time } from "./format";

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
        <li role="none">
          <div class="nav" style={{ "--depth": String(b.depth) }} aria-current={view() === "files" && folderId() === d.id ? "page" : undefined}>
            <Show when={kids().has(d.id)} fallback={<span class="twist" />}>
              <button class="twist" aria-expanded={open().has(d.id)} aria-label={`Folders in ${d.name}`} onClick={() => flip(d.id)}>
                <Icon name="right" />
              </button>
            </Show>
            <button class="nav grow cut" onClick={() => (void openFolder(d.id), p.onGo())}>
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
  return (
    <nav class={`sidebar ${p.open ? "open" : ""}`} aria-label="Vault">
      <button class="nav vault" aria-current={view() === "files" && folderId() === vault()!.root ? "page" : undefined} onClick={() => (void openFolder(vault()!.root), p.onGo())}>
        <Icon name="vault" />
        <span class="cut">{title()}</span>
      </button>
      <Show when={vault()!.owner && vault()!.recovery !== "recovery-ready"}>
        <button class="nav stalled" onClick={() => to("settings")}>
          <Icon name="warn" />
          Recovery kit not tested
        </button>
      </Show>
      <div class="tree">
        <Tree onGo={p.onGo} />
      </div>
      <Item
        view="transfers"
        icon="transfers"
        label="Transfers"
        count={stalled() ? `${stalled()} need you` : active().length ? `${active().length} active` : interrupted().length ? `${interrupted().length} to resume` : ""}
      />
      <Item view="trash" icon="trash" label="Trash" />
      <div class="foot" />
      <Show when={vault()!.owner}>
        <Item view="storage" icon="storage" label="Storage and copies" />
      </Show>
      <Item view="devices" icon="devices" label="Devices" />
      <Item view="settings" icon="settings" label="Settings" />
      <button class="nav" onClick={() => leave(lock)}>
        <Icon name="lock" />
        Lock
      </button>
    </nav>
  );
}

/** Problems stay on the first view, each with its cause and its action. */
function Banners() {
  const failing = () => coverage()?.targets.find((t) => t.lastError && t.lag > 0);
  return (
    <>
      <Show when={security()}>
        <div class="banner security" role="alert">
          <Icon name="warn" />
          <div class="grow">
            <b>Security warning.</b> {security().replace(/^security warning: /, "")}. Do not trust this service until you
            know why; your verified history stays as it was.
          </div>
        </div>
      </Show>
      <Show when={expired()}>
        <div class="banner">
          <Icon name="warn" />
          <span class="grow">The account session ended. The vault stays unlocked until you leave this page.</span>
          <button class="btn" onClick={() => void signIn()}>
            Sign in again
          </button>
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
  const key = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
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
            <Files onMenu={() => setOpen((o) => !o)} />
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

const TITLES: Record<View, string> = {
  files: "Files", transfers: "Transfers", trash: "Trash", devices: "Devices", storage: "Storage and copies", settings: "Settings",
};

export function App() {
  onMount(() => void start());
  // The browser keeps titles in its history, so no name of the vault or of
  // a file is in them.
  createEffect(() => (document.title = phase() === "open" ? `${TITLES[view()]} - Drive` : "Drive"));
  return (
    <>
      <ErrorBoundary fallback={(e) => <Broken error={e} />}>
        <Show when={phase() === "open" && vault()} fallback={<Launch />}>
          <Frame />
        </Show>
      </ErrorBoundary>
      <div class="sr" aria-live="polite">{announced()}</div>
      <Show when={toast()}>
        {(t) => (
          <div class="toast" role="status">
            <span class="grow">{t().text}</span>
            <Show when={t().undo}>
              <button
                class="btn"
                onClick={() => {
                  const undo = t().undo!;
                  setToast(null);
                  undo();
                }}
              >
                Undo
              </button>
            </Show>
          </div>
        )}
      </Show>
    </>
  );
}
