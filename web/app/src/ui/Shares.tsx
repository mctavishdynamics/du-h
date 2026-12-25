// What shows of shared folders: the list in the sidebar, making and joining
// one, its people, and the move of files between vaults.

import { createResource, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { SHARED } from "../core/place";
import { above, OWN, type Audience } from "./port";
import {
  asks, attempt, change, core, epoch, forgetDevice, go, leave, lock, offline, prepareKeys, say, setPhase, signOut, telling, temporary, title, vault,
} from "./store";
import { create, frame, frames, join, KITS, moving, needsPassphrase, offers, own, people as names, prepareRing, rows, show, shown, unlocked, type Joining, type Offer } from "./shares";
import * as moves from "./moves";
import { Card, guess, Holding } from "./Launch";
import { Dialog, Icon, Loaded, Secret, Setting, Standing } from "./parts";
import { plain, plural, size, when } from "./format";

const ROLE: Record<string, string> = { read: "Can look", contribute: "Can add and change files", manage: "Can manage people and delete forever", owner: "Yours" };

// -- the list ------------------------------------------------------------------------

/** The shared folders: a place of its own beside the files. */
export function SharedList() {
  const [making, setMaking] = createSignal<"new" | "join" | null>(null);
  const [found, { refetch }] = createResource(() => !SHARED && !temporary() && !offline() && (rows().length, true), () => offers().catch(() => []));
  // An invitation, or a folder made on another device, shows without a reload.
  const timer = setInterval(() => !SHARED && document.visibilityState === "visible" && void refetch(), 60_000);
  onCleanup(() => clearInterval(timer));
  return (
    <div class="section shared">
      <Show when={!SHARED && !temporary()}>
        <div class="actions">
          <Show when={vault()?.contribute}><button class="btn" disabled={offline()} onClick={() => setMaking("new")}><Icon name="plus" />New shared folder</button></Show>
          <button class="btn" disabled={offline()} onClick={() => setMaking("join")}><Icon name="people" />Join a shared folder</button>
        </div>
      </Show>
      <Show when={!SHARED && found.latest?.length}>
        <div class="standing">
          <span class="grow">{plural(found.latest!.length, "folder")} to join</span>
          <button class="btn primary" onClick={() => setMaking("join")}>Join</button>
        </div>
      </Show>
      <Show when={SHARED || !temporary()} fallback={<p class="dim">This browser keeps nothing, so it opens no shared folders.</p>}>
        <Show when={rows().length} fallback={<p class="dim">No shared folders yet. A shared folder has its own keys, and each person in it uses their own devices.</p>}>
          <ul class="table">
            <For each={rows()}>
              {(r) => (
                <li>
                  <button class="nav" aria-label={`Shared folder ${r.name}${r.needs ? `, ${r.needs}` : ""}`} aria-current={SHARED === r.vaultId ? "true" : undefined}
                    onClick={() => (SHARED === r.vaultId ? go("files") : show(r.vaultId))}>
                    <Icon name="folder" />
                    <span class="cut grow">{r.name}</span>
                    <Show when={r.needs}><span class="mark">{r.needs}</span></Show>
                    <Icon name="right" />
                  </button>
                </li>
              )}
            </For>
          </ul>
        </Show>
      </Show>
      <Show when={making() === "new"}><NewShare onClose={() => setMaking(null)} /></Show>
      <Show when={making() === "join"}><JoinShare onClose={() => (setMaking(null), void refetch())} /></Show>
    </div>
  );
}

/** The first key of the bar in a frame: the way back. */
export const Back = () => (
  <button class="btn" onClick={() => show(null)}>
    <Icon name="left" />
    <span class="cut back-name">{own() ? `Back to ${own()}` : "All shared folders"}</span>
  </button>
);

/** The frames of the folders that were opened. One of them shows at most. */
export function Frames() {
  return (
    <For each={frames()}>
      {(id) => (
        <iframe class="folder" classList={{ away: shown() !== id }} inert={shown() !== id} title={rows().find((r) => r.vaultId === id)?.name ?? "Shared folder"} src={`/?shared=${id}`} ref={(f) => frame(id, f)} />
      )}
    </For>
  );
}

// -- making and joining ------------------------------------------------------------------

/** The first shared folder needs the unlock passphrase once: it seals the
 *  keys of all of them. */
function RingPassphrase(p: { pass: string; again: string; onPass: (v: string) => void; onAgain: (v: string) => void }) {
  return (
    <Show when={needsPassphrase()}>
      <Show when={vault()} fallback={
        <>
          <p class="dim">A passphrase protects the keys of shared folders in this browser. It never leaves the browser and is not your account password.</p>
          <Secret label="Unlock passphrase, at least 10 characters" autocomplete="new-password" value={p.pass} onInput={p.onPass} />
          <Secret label="Repeat it" autocomplete="new-password" value={p.again} onInput={p.onAgain} />
        </>
      }>
        <Secret label="Unlock passphrase of this browser" autocomplete="current-password" value={p.pass} onInput={p.onPass} />
        <p class="small dim">It is needed once. From then on it opens your own files and the shared folders together.</p>
      </Show>
    </Show>
  );
}

function ringFields() {
  const [pass, setPass] = createSignal("");
  const [again, setAgain] = createSignal("");
  const prepare = async () => {
    if (!needsPassphrase()) return;
    if (!vault() && pass().length < 10) throw new Error("Use at least 10 characters for the passphrase.");
    if (!vault() && pass() !== again()) throw new Error("The two entries of the passphrase differ.");
    await prepareRing(pass());
  };
  return { prepare, View: () => <RingPassphrase pass={pass()} again={again()} onPass={setPass} onAgain={setAgain} /> };
}

function NewShare(p: { onClose: () => void }) {
  const [name, setName] = createSignal("");
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const ring = ringFields();
  return (
    <Dialog title="New shared folder" onClose={() => !busy() && p.onClose()}>
      <form class="section" onSubmit={async (e) => {
        e.preventDefault();
        setBusy(true);
        setError("");
        try {
          await ring.prepare();
          const id = await create(name().trim());
          p.onClose();
          show(id);
        } catch (x) {
          setError(plain(x));
        }
        setBusy(false);
      }}>
        <p>A shared folder is a vault of its own that belongs to you. The people that you invite can open what is in it, and nothing else of yours.</p>
        <p class="dim">Its recovery key goes into your own vault, in the folder {KITS}. So the one kit that you keep still reaches everything. What it holds counts for your quota.</p>
        <label class="field">Name of the folder
          <input class="input" autocomplete="off" value={name()} onInput={(e) => setName(e.currentTarget.value)} />
        </label>
        {ring.View()}
        <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
        <footer>
          <button type="button" class="btn" disabled={busy()} onClick={p.onClose}>Cancel</button>
          <button class="btn primary" disabled={busy() || !name().trim()}>{busy() ? "Making the folder…" : "Make the folder"}</button>
        </footer>
      </form>
    </Dialog>
  );
}

function JoinSteps(p: { onClose: () => void; onJoined: (id: string) => void }) {
  const [list] = createResource(() => offers().catch(() => [] as Offer[]));
  const [chosen, setChosen] = createSignal<Offer | null>(null);
  const [code, setCode] = createSignal("");
  const [label, setLabel] = createSignal(vault()?.label ?? guess());
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [asked, setAsked] = createSignal<Joining | null>(null);
  const [copied, setCopied] = createSignal(false);
  const ring = ringFields();
  let open = true;
  onCleanup(() => ((open = false), asked()?.stop()));
  return (
    <Show when={asked()} fallback={
      <form class="section" onSubmit={async (e) => {
        e.preventDefault();
        setBusy(true);
        setError("");
        try {
          await ring.prepare();
          const j = await join(chosen() ?? { code: code().trim() }, label().trim());
          if (!open) return j.stop();
          setAsked(j);
          j.done.then((id) => open && p.onJoined(id), (x) => open && (setAsked(null), setError(plain(x))));
        } catch (x) {
          setError(plain(x));
        }
        setBusy(false);
      }}>
        <Show when={list.latest?.length}>
          <div class="ways" role="radiogroup" aria-label="Which folder">
            <For each={list.latest}>
              {(o) => (
                <label class="check">
                  <input type="radio" name="offer" checked={chosen()?.vaultId === o.vaultId} onChange={() => setChosen(o)} />
                  <span>Folder {o.vaultId.slice(0, 8)}<br /><span class="dim">{o.role === "owner" ? "Yours, from another device" : `You joined it: ${ROLE[o.role]?.toLowerCase()}`}. Its name shows once this browser is in it.</span></span>
                </label>
              )}
            </For>
            <label class="check"><input type="radio" name="offer" checked={!chosen()} onChange={() => setChosen(null)} /><span>Another one, with an invitation code</span></label>
          </div>
        </Show>
        <Show when={!chosen()}>
          <label class="field">Invitation code
            <input class="input mono" autocomplete="off" spellcheck={false} value={code()} placeholder="share-…" onInput={(e) => setCode(e.currentTarget.value)} />
          </label>
          <p class="small dim">The owner of the folder gave it to you. It works once.</p>
        </Show>
        <label class="field">Name of this device
          <input class="input" value={label()} onInput={(e) => setLabel(e.currentTarget.value)} />
        </label>
        {ring.View()}
        <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
        <footer>
          <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
          <button class="btn primary" disabled={busy() || !label().trim() || (!chosen() && !code().trim())}>{busy() ? "Asking…" : "Ask to join"}</button>
        </footer>
      </form>
    }>
      {(j) => (
        <div class="section">
          <Holding />
          <p>Tell this code to the owner of the folder, in person or on a call. The owner types it on a device that is in the folder.</p>
          <p class="code mono">{j().fingerprint}</p>
          <p class="dim" role="status">Waiting for the approval…</p>
          <div class="actions">
            <button class="btn" onClick={() => void attempt(async () => { await navigator.clipboard.writeText(j().fingerprint); setCopied(true); })}>{copied() ? "Copied" : "Copy the code"}</button>
            <button class="btn" onClick={() => (j().stop(), p.onClose())}>Stop</button>
          </div>
        </div>
      )}
    </Show>
  );
}

const JoinShare = (p: { onClose: () => void }) => (
  <Dialog title="Join a shared folder" onClose={p.onClose}><JoinSteps onClose={p.onClose} onJoined={(id) => (p.onClose(), show(id))} /></Dialog>
);

/** The page of a person who has shared folders here and no own vault. */
export function SharesPage() {
  return (
    <Card title="Shared folders">
      <Show when={rows().length || !unlocked()} fallback={<p class="dim">This browser has no shared folder yet.</p>}>
        <SharedRows />
      </Show>
      <SharedJoin />
      <div class="actions">
        <button class="btn" onClick={() => setPhase("setup")}>Set up my own files</button>
        <button class="btn" onClick={() => leave(lock)}>Lock</button>
        <button class="btn" onClick={() => signOut()}>Sign out</button>
      </div>
    </Card>
  );
}
const SharedRows = () => (
  <ul class="table">
    <For each={rows()}>
      {(r) => <li class="line"><Icon name="people" /><span class="grow cut">{r.name}</span><button class="btn primary" aria-label={`Open ${r.name}`} onClick={() => show(r.vaultId)}>Open</button></li>}
    </For>
  </ul>
);
function SharedJoin() {
  const [on, setOn] = createSignal(false);
  return (
    <>
      <div><button class="btn" onClick={() => setOn(true)}>Join a shared folder</button></div>
      <Show when={on()}><JoinShare onClose={() => setOn(false)} /></Show>
    </>
  );
}
/** Joining from a browser that has nothing yet. */
export const FirstJoin = (p: { onBack: () => void }) => (
  <Card title="Join a shared folder">
    <JoinSteps onClose={p.onBack} onJoined={(id) => (setPhase("shares"), show(id))} />
  </Card>
);

/** A folder that does not open. The others and the own files still do. */
export function Shut(p: { why: string }) {
  const [sure, setSure] = createSignal(false);
  return (
    <Card title="This shared folder does not open">
      <p role="alert">{p.why}</p>
      <p class="dim">Your other files are not affected. What you downloaded from the folder is still yours to read.</p>
      <div class="actions">
        <button class="btn primary" onClick={() => location.reload()}>Try again</button>
        <button class="btn" onClick={() => show(null)}>{own() ? "Back to my files" : "Back"}</button>
        <Show when={sure()} fallback={<button class="btn quiet" onClick={() => setSure(true)}>Remove it from this browser</button>}>
          <button class="btn danger" onClick={() => void forgetDevice()}>Delete its keys here</button>
        </Show>
      </div>
      <Show when={sure()}><p>This browser then has no key of the folder. To come back, you join it again.</p></Show>
    </Card>
  );
}

// -- people ---------------------------------------------------------------------------------

interface Person {
  member: string; name: string | null; problem?: string | null; role: string; state: string; expiresAt?: number; me: boolean;
  devices: { device: string; label: string }[]; mustRemove: boolean;
}

export function People() {
  const [list, { refetch }] = createResource(epoch, async () => (await core.call<{ people: Person[] }>("people")).people);
  const timer = setInterval(() => document.visibilityState === "visible" && void refetch(), 10_000);
  onCleanup(() => clearInterval(timer));
  const [inviting, setInviting] = createSignal(false);
  const [removing, setRemoving] = createSignal<Person | null>(null);
  const [leaving, setLeaving] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [left, setLeft] = createSignal<number | null>(null);
  const me = () => vault()!.person;
  const ready = () => !!me() || vault()!.recovery === "recovery-ready";
  const manages = () => vault()!.owner;
  const work = async (f: () => Promise<unknown>) => {
    setBusy(true);
    await attempt(f);
    setBusy(false);
  };
  const state = (x: Person) =>
    x.mustRemove ? (x.state === "unlisted" ? "Has access, and the service does not list them. If you do not know why, remove them." : "Left or was removed at the service, and the devices still have keys. Remove them.")
      : x.state === "invited" ? `Invited; the code works until ${when((x.expiresAt ?? 0) * 1000)}`
        : x.state === "expired" ? "The invitation ended unused"
          : x.devices.length ? `On ${x.devices.map((d) => d.label).join(", ")}` : "Accepted; no device joined yet";
  return (
    <>
      <Show when={manages() && !me() && !ready()}>
        <Standing flag="recoverable" mark="pending" title="The recovery key is not in your own vault yet" actions={
          <button class="btn primary" disabled={busy() || offline()} onClick={() => void work(async () => { await above!.keepKit(SHARED); say("The recovery key is in your own vault."); })}>{busy() ? "Storing it…" : "Store it now"}</button>
        }>
          Before anybody joins, the recovery key of this folder has to be a file in your own vault. Then your one recovery kit reaches this folder too.
        </Standing>
      </Show>
      <section class="section">
        <h2>Who can open this folder</h2>
        <Loaded of={list} retry={() => void refetch()}>
          <ul class="table">
            <li class="line"><span class="grow"><span class="lead">{me() ? "The owner" : "You"}</span><br /><span class="small dim">Owns the folder; it counts for the owner's quota, and the owner's recovery covers everything in it</span></span></li>
            <For each={list.latest}>
              {(x) => (
                <li class="line">
                  <span class="grow">
                    <span class="lead">{x.name ?? `Somebody (${x.member.slice(0, 8)})`}</span>{x.member === me()?.member ? <span class="dim"> (you)</span> : ""}<br />
                    <span class="small dim">{ROLE[x.role]}. </span><span class="small" classList={{ dim: !x.mustRemove, stalled: x.mustRemove }}>{state(x)}</span>
                    <Show when={x.problem}><br /><span class="small stalled">{x.problem}</span></Show>
                  </span>
                  <Show when={manages() && x.member !== me()?.member}>
                    <button class="btn danger" aria-label={`Remove ${x.name ?? "this person"}`} disabled={offline()} onClick={() => setRemoving(x)}>Remove</button>
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </Loaded>
        <Show when={manages()} fallback={<p class="dim">The owner invites and removes people.</p>}>
          <div class="actions"><button class="btn primary" disabled={!ready() || offline() || busy()} onClick={() => setInviting(true)}>Invite a person</button></div>
          <Show when={asks().length}><p><button class="name-link" onClick={() => go("devices")}>{plural(asks().length, "device")} {asks().length === 1 ? "waits" : "wait"} for approval</button></p></Show>
        </Show>
      </section>
      <section class="section">
        <h2>This folder</h2>
        <ul class="table">
          <Show when={manages() && !me() && ready()}>
            <Setting title="Recovery key" text={`It is in your own vault, in ${KITS}. Make a new one if somebody saw that file.`}>
              <button class="btn" disabled={busy() || offline()} onClick={() => void work(async () => {
                await above!.newKey(SHARED, setLeft).finally(() => setLeft(null));
                say("The folder has a new recovery key, and its file is in your own vault.");
              })}>{busy() && left() !== null ? `${plural(left()!, "revision")} left…` : busy() ? "Working…" : "New recovery key"}</button>
            </Setting>
          </Show>
          <Show when={me()}>
            <Setting title="Leave this folder" text="Your account gives up the folder, and this browser deletes its keys. Files that you added stay there.">
              <button class="btn danger" onClick={() => setLeaving(true)}>Leave</button>
            </Setting>
          </Show>
        </ul>
        <p class="small dim">The server sees that these accounts share a folder, their roles, and the sizes and times of changes. It sees no names of people or files.</p>
      </section>
      <Show when={inviting()}><Invite onClose={() => (setInviting(false), void refetch())} /></Show>
      <Show when={removing()} keyed>
        {(x) => (
          <Dialog title={`Remove ${x.name ?? "this person"}?`} alert onClose={() => setRemoving(null)} footer={
            <>
              <button class="btn" onClick={() => setRemoving(null)}>Keep them</button>
              <button class="btn danger" disabled={busy()} onClick={() => void work(async () => {
                await prepareKeys();
                await change("removePerson", { member: x.member });
                setRemoving(null);
                say(`${x.name ?? "The person"} was removed.`);
              }).then(() => refetch())}>{busy() ? "Removing…" : "Remove"}</button>
            </>
          }>
            <p>{x.devices.length ? `${plural(x.devices.length, "device")} of theirs lose access at once, and the folder gets new keys.` : "The invitation ends."}</p>
            <p class="dim">They keep what they downloaded or copied, and may keep the keys that they had until now. What you add from now on they cannot read.</p>
          </Dialog>
        )}
      </Show>
      <Show when={leaving()}>
        <Dialog title={`Leave ${title()}?`} alert onClose={() => setLeaving(false)} footer={
          <>
            <button class="btn" onClick={() => setLeaving(false)}>Stay</button>
            <button class="btn danger" disabled={busy()} onClick={() => void work(async () => { await core.call("leaveVault", { vaultId: SHARED }); await forgetDevice(); })}>Leave</button>
          </>
        }>
          <p>To come back you need a new invitation. The owner is told to remove your devices.</p>
        </Dialog>
      </Show>
    </>
  );
}

const ROLES: [string, string, string][] = [
  ["read", "Can look", "Opens and downloads files."],
  ["contribute", "Can add and change files", "Also adds, renames, moves and trashes."],
  ["manage", "Can manage", "Also invites and removes people, and deletes forever. Only for somebody who may act for you here."],
];

function Invite(p: { onClose: () => void }) {
  const [name, setName] = createSignal("");
  const [role, setRole] = createSignal("contribute");
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [made, setMade] = createSignal<{ code: string; expiresAt: number } | null>(null);
  const [copied, setCopied] = createSignal(false);
  return (
    <Dialog title={made() ? `Invitation for ${name().trim()}` : "Invite a person"} alert={!!made()} onClose={p.onClose}>
      <Show when={made()} fallback={
        <form class="section" onSubmit={async (e) => {
          e.preventDefault();
          setBusy(true);
          setError("");
          try {
            setMade(await core.call("invite", { name: name().trim(), role: role() }));
          } catch (x) {
            setError(plain(x));
          }
          setBusy(false);
        }}>
          <label class="field">Name of the person
            <input class="input" autocomplete="off" value={name()} onInput={(e) => setName(e.currentTarget.value)} />
          </label>
          <div class="ways" role="radiogroup" aria-label="What they may do">
            <For each={ROLES}>
              {([id, word, text]) => <label class="check"><input type="radio" name="role" checked={role() === id} onChange={() => setRole(id)} /><span>{word}<br /><span class="dim">{text}</span></span></label>}
            </For>
          </div>
          <p class="small dim">To change this later, remove the person and invite them again.</p>
          <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
          <footer>
            <button type="button" class="btn" onClick={p.onClose}>Cancel</button>
            <button class="btn primary" disabled={busy() || !name().trim()}>{busy() ? "Making the code…" : "Make the invitation"}</button>
          </footer>
        </form>
      }>
        {(m) => (
          <div class="section">
            <p>Give this code to {name().trim()} yourself, for example in a message. It shows only now, and works once until {when(m().expiresAt * 1000)}.</p>
            <p class="invitation mono">{m().code}</p>
            <p class="dim">The code alone opens nothing. Their device then shows a second code. Let them tell it to you in person or on a call, and type it under Devices.</p>
            <footer>
              <button class="btn" onClick={() => void attempt(async () => { await navigator.clipboard.writeText(m().code); setCopied(true); })}>{copied() ? "Copied" : "Copy the code"}</button>
              <button class="btn primary" onClick={p.onClose}>Done</button>
            </footer>
          </div>
        )}
      </Show>
    </Dialog>
  );
}

/** Before a contributor's first upload. */
export function Telling() {
  return (
    <Show when={telling()} keyed>
      {(answer) => (
        <Dialog title="Before you add files here" alert onClose={() => answer(false)} footer={
          <>
            <button class="btn" onClick={() => answer(false)}>Do not add</button>
            <button class="btn primary" onClick={() => answer(true)}>I understand</button>
          </>
        }>
          <p>What you add to {title()} belongs to the owner's vault. The owner's offline recovery kit opens it, also after you leave, and the owner can delete it forever.</p>
          <p class="dim">This is asked once in this browser.</p>
        </Dialog>
      )}
    </Show>
  );
}

// -- moves ----------------------------------------------------------------------------------

/** Whether files of this vault can go anywhere else. */
export const elsewhere = () => ends().length > 0;
const ends = () => [
  ...(SHARED && own() !== null ? [{ id: OWN, name: own()! }] : []),
  ...rows().filter((r) => r.vaultId !== SHARED && r.writable !== false).map((r) => ({ id: r.vaultId, name: r.name })),
];

export function ToVault(p: { ids: string[]; onClose: () => void }) {
  const [to, setTo] = createSignal<string | null>(ends().length === 1 ? ends()[0].id : null);
  const [plan, setPlan] = createSignal<Audience | null>(null);
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const from = SHARED || OWN;
  const run = async (f: () => Promise<void>) => {
    setBusy(true);
    setError("");
    try {
      await f();
    } catch (x) {
      setError(plain(x));
    }
    setBusy(false);
  };
  const look = () => run(async () => void setPlan(await (above ? above.audience(from, to()!, p.ids) : moves.audience(from, to()!, p.ids))));
  const begin = () => run(async () => {
    const a = plan()!;
    // What the destination asks shows in its own frame.
    if (above) await above.move(from, to()!, p.ids, a.confirm);
    else await moves.start(from, to()!, p.ids, a.confirm);
    p.onClose();
  }).catch(() => {});
  return (
    <Dialog title={plan() ? `Move to ${plan()!.target}?` : "Move to another vault"} alert={!!plan()} onClose={p.onClose} footer={
      <>
        <button class="btn" onClick={p.onClose}>Cancel</button>
        <Show when={plan()} fallback={<button class="btn primary" disabled={to() === null || busy()} onClick={() => void look()}>{busy() ? "Looking…" : "Continue"}</button>}>
          <button class="btn primary" disabled={busy()} onClick={() => void begin()}>{busy() ? "Starting…" : plan()!.gains.length ? "Give them access and move" : "Move"}</button>
        </Show>
      </>
    }>
      <Show when={plan()} fallback={
        <div class="ways" role="radiogroup" aria-label="Where to">
          <For each={ends()}>{(e) => <label class="check"><input type="radio" name="vault" checked={to() === e.id} onChange={() => setTo(e.id)} /><span>{e.name}</span></label>}</For>
        </div>
      }>
        {(a) => (
          <>
            <Show when={a().gains.length} fallback={<p>{to() === OWN ? "Only you can open the files there." : "Nobody else can open that folder yet. People that you invite later can."}</p>}>
              <p><b>These people can open the files then:</b> {names(a().gains)}.</p>
            </Show>
            <p>{plural(a().files, "file")}{a().folders ? ` in ${plural(a().folders, "folder")}` : ""}, {size(a().bytes)}. Each one is copied under the keys of the other vault and read back there. Only then the source goes to the trash.</p>
            <p class="dim">Earlier versions stay with the source, in its trash.{SHARED ? " People of this folder keep what they downloaded." : ""}</p>
          </>
        )}
      </Show>
      <Show when={error()}><p class="error" role="alert">{error()}</p></Show>
    </Dialog>
  );
}

/** The moves that are not complete, on both sides. */
export function Moves() {
  const mine = () => moving().filter((m) => [m.from, m.to].includes(SHARED || OWN));
  return (
    <For each={mine()}>
      {(m) => (
        <div class="banner" role="status">
          <Icon name={m.state === "stopped" ? "warn" : "transfers"} />
          <span class="grow">{m.state === "stopped" ? `The move of ${m.title} to ${m.target} stopped: ${m.reason} Nothing is lost; files can be in both places.` : moves.words(m)}</span>
          <Show when={m.state === "stopped"}>
            <button class="btn" onClick={() => (above ? above.again(m.id) : void moves.again(m.id))}>Go on</button>
            <button class="btn quiet" onClick={() => (above ? above.giveUp(m.id) : void moves.giveUp(m.id))}>Leave it so</button>
          </Show>
        </div>
      )}
    </For>
  );
}

/** Tells the page around the frame what its row says, and stores the
 *  recovery key of a folder that was just made. */
export function Told() {
  const needs = () => (asks().length ? `${asks().length} waiting` : vault()?.owner && !vault()?.person && vault()?.recovery !== "recovery-ready" ? "not ready" : undefined);
  onMount(() => {
    if (vault()!.owner && !vault()!.person && vault()!.recovery !== "recovery-ready") void attempt(() => above!.keepKit(SHARED));
  });
  const [said] = createResource(() => JSON.stringify([vault()?.name, needs(), vault()?.contribute]), async () => above!.tell(SHARED, { name: vault()?.name ?? undefined, needs: needs() }));
  void said;
  return null;
}

