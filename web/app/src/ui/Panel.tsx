// The preview panel and the version history of one file.

import { createEffect, createMemo, createResource, createSignal, For, on, onCleanup, Show } from "solid-js";
import type { Entry } from "../core/types";
import type { CoreError } from "../core/client";
import * as streams from "../core/streams";
import { Dialog, evidence, Glyph, IconButton, Loaded, State, Strip } from "./parts";
import { Picture } from "./Files";
import { FolderStorage } from "./FolderStorage";
import { isPdf, isText, PdfView, TextView } from "./Read";
import { attempt, change, checked, core, download, downloadItems, epoch, facts, fail, key, note, offline, say, setChecked, vault, wantFacts } from "./store";
import { clock, plain, size, when, written } from "./format";

const PLAYS = /\.(mp4|m4v|mov|webm|mkv|mp3|m4a|flac|ogg|opus|wav)$/i;

type Sheet = { url: string; width: number; height: number; stepMs: number; columns: number; pictures: number; durationMs: number };

/** Small pictures of a video at even steps: the one under the pointer shows,
 *  and a press goes there. The arrow keys do the same. */
function Scrub(p: { entry: Entry; onSeek: (seconds: number) => void }) {
  const [sheet, setSheet] = createSignal<Sheet>();
  const [at, setAt] = createSignal(0);
  const [shown, setShown] = createSignal(false);
  createEffect(
    on(
      createMemo(() => p.entry.version),
      (version) => {
        const c = new AbortController();
        setSheet();
        setAt(0);
        let url = "";
        // Without a sheet the player works as before.
        core.sidecar(p.entry.id, version!, "scrub", c.signal).then((r) => {
          if (c.signal.aborted || r.ok.state !== "ready") return;
          url = URL.createObjectURL(new Blob([r.data as BlobPart], { type: "image/jpeg" }));
          setSheet({ url, ...r.ok });
        }).catch(() => {});
        onCleanup(() => {
          c.abort();
          URL.revokeObjectURL(url);
        });
      },
    ),
  );
  return (
    <Show when={sheet()}>
      {(s) => {
        const seconds = () => (at() * s().stepMs) / 1000;
        const go = (n: number) => setAt(Math.max(0, Math.min(s().pictures - 1, n)));
        return (
          <div class="scrub" onPointerLeave={() => setShown(false)}>
            <Show when={shown()}>
              <div
                class="moment"
                style={{
                  width: `${s().width}px`,
                  height: `${s().height}px`,
                  "background-image": `url(${s().url})`,
                  "background-position": `-${(at() % s().columns) * s().width}px -${Math.floor(at() / s().columns) * s().height}px`,
                }}
              ><span>{clock(seconds())}</span></div>
            </Show>
            <input
              type="range"
              aria-label="Find a place in the video"
              aria-valuetext={clock(seconds())}
              min={0}
              max={s().pictures - 1}
              value={at()}
              onPointerMove={(e) => {
                const box = e.currentTarget.getBoundingClientRect();
                go(Math.floor(((e.clientX - box.left) / box.width) * s().pictures));
                setShown(true);
              }}
              // The value is there already, so the press alone changes nothing.
              onClick={() => p.onSeek(seconds())}
              onFocus={() => setShown(true)}
              onBlur={() => setShown(false)}
              onInput={(e) => {
                go(Number(e.currentTarget.value));
                setShown(true);
                p.onSeek(seconds());
              }}
            />
          </div>
        );
      }}
    </Show>
  );
}

const FORMS: Record<streams.Wanted, string> = { copy: "streaming copy", low: "copy for a slow connection", original: "original" };
/** The browser says that the person saves data, or that the line is slow. */
const slow = () => {
  const c = (navigator as { connection?: { saveData?: boolean; effectiveType?: string } }).connection;
  return !!c?.saveData || /2g/.test(c?.effectiveType ?? "");
};

function Player(p: { entry: Entry }) {
  let video: HTMLVideoElement | undefined;
  const [src, setSrc] = createSignal("");
  const [error, setError] = createSignal("");
  const [wanted, setWanted] = createSignal<streams.Wanted>(slow() ? "low" : "copy");
  const [playing, setPlaying] = createSignal<{ playing: streams.Wanted; has: Record<streams.Wanted, boolean>; plan: streams.Plan }>();
  let release = () => {};
  const version = createMemo(() => p.entry.version);
  createEffect(
    on(
      [version, wanted],
      async ([version, whole]) => {
        setSrc("");
        release();
        setError("");
        setPlaying();
        const s = await attempt(() => streams.playable(core, p.entry.id, version!, whole));
        if (!s) return setError("This browser cannot play from the vault. Download the file to play it.");
        release = s.release;
        setPlaying(s);
        setSrc(s.url);
      },
    ),
  );
  onCleanup(() => release());
  return (
    <>
    <Show when={!error()} fallback={<p class="dim">{error()}</p>}>
      <Show when={src()} fallback={<p class="dim">Opening…</p>}>
        <video
          ref={video}
          src={src()}
          controls
          preload="metadata"
          aria-label={p.entry.name}
          onError={() => setError("This browser cannot decode this format. The file is intact; download it to play it.")}
        />
      </Show>
    </Show>
    <Show when={p.entry.media === "video-poster" && src() && !error()}>
      <Scrub entry={p.entry} onSeek={(t) => video && (video.currentTime = t)} />
    </Show>
    <Show when={playing()}>
      {(s) => (
        <p class="small dim">
          <Show when={!error()}>
            {s().playing === "original"
              ? `Playing the original, ${size(s().plan.size)}. `
              : `Playing the ${FORMS[s().playing]}, ${s().plan.width} by ${s().plan.height}, ${size(s().plan.size)}. `}
            Every part is verified before the player gets it.{" "}
          </Show>
          <Show when={error() && !s().has.copy && !s().has.low}>If a computer of this vault makes a streaming copy, it plays here.</Show>
          <Show when={s().has.copy || s().has.low}>
            <For each={(["copy", "low", "original"] as const).filter((w) => w !== s().playing && s().has[w])}>
              {(w) => <button class="btn" onClick={() => (setPlaying(), setWanted(w))}>Play the {FORMS[w]}</button>}
            </For>
          </Show>
        </p>
      )}
    </Show>
    </>
  );
}

export function Panel(p: {
  entry: Entry | null;
  count: number;
  writable: boolean;
  onClose: () => void;
  /** Shows the picture over the whole window. */
  onView: () => void;
  onVersions: () => void;
  onRename: () => void;
  onMove: () => void;
  onTrash: () => void;
}) {
  const [state, setState] = createSignal("");
  const [again, setAgain] = createSignal(0);
  const [playing, setPlaying] = createSignal(false);
  const [verifying, setVerifying] = createSignal(false);
  // A folder that is read again gives new entries of the same versions, and
  // that stops no player.
  const version = createMemo(() => p.entry?.version);
  createEffect(on(version, () => (setPlaying(false), setState(""))));
  createEffect(() => p.entry && wantFacts([p.entry]));
  // Another device makes the preview, and nothing tells when it is there.
  createEffect(() => {
    again();
    if (state() !== "pending" || offline()) return;
    const t = setTimeout(() => setAgain((n) => n + 1), 5000);
    onCleanup(() => clearTimeout(t));
  });
  const verify = async (e: Entry) => {
    setVerifying(true);
    try {
      const r = await core.verify(e.id, e.version!);
      setChecked(key(e), { at: r.at, ok: r.matches });
      if (r.matches) say(`${e.name} matches the digest of its source.`);
      else fail(`${e.name} does not match the digest of its source.`);
    } catch (x) {
      // Only what the storage holds counts against the file. A lost
      // connection or a lock says nothing about it.
      if ((x as CoreError).kind === "integrity") {
        setChecked(key(e), { at: Date.now(), ok: false });
        fail(`${e.name} is damaged. ${plain(x)}.`);
      } else if ((x as CoreError).kind !== "locked") {
        note(x);
        fail(`The check could not finish: ${plain(x)}. Nothing is known against the file.`);
      }
    }
    setVerifying(false);
  };
  return (
    <aside class="panel" aria-label="Preview" onKeyDown={(e) => e.key === "Escape" && p.onClose()}>
      <header>
        <h3 class="grow whole" title={p.entry?.name}>{p.entry?.name ?? "Preview"}</h3>
        <Show when={p.entry?.kind === "file"}>
          <Strip flags={evidence(p.entry!)} full />
        </Show>
        <IconButton icon="close" label="Close the preview" onClick={p.onClose} />
      </header>
      <Show when={p.entry} fallback={<State><p>{p.count ? `${p.count} items selected.` : "Select an item to see it here."}</p></State>}>
        {(e) => (
          <div class="scroll">
            <Show when={e().kind === "file"} fallback={
              <>
                <p class="dim">A folder. Press Enter to open it.</p>
                <div class="actions"><button class="btn" onClick={() => void downloadItems([e()])}>Download as ZIP</button></div>
                <FolderStorage folder={e().id} />
              </>
            }>
              <Show when={e().conflict}>
                <p class="stalled">Two devices changed this file at the same time, so this version is a file of its own. Compare the two, then rename or delete this one.</p>
              </Show>
              <div class="show" classList={{ reads: isPdf(e().name) || isText(e().name) }}>
                <Show when={!isPdf(e().name)} fallback={<PdfView entry={e()} />}>
                <Show when={!isText(e().name)} fallback={<TextView entry={e()} />}>
                <Show when={playing()} fallback={
                  <Show when={e().media || PLAYS.test(e().name)} fallback={<p class="dim">This kind of file has no preview.</p>}>
                    {/* The picture stays, though out of sight: it asks again. */}
                    <div class="held" hidden={!["ready", ""].includes(state())}>
                      <Show when={e().media === "image-previews"} fallback={<Picture entry={e()} role="poster" again={again()} onState={setState} />}>
                        <button class="larger" aria-label="Show the picture larger" title="Show the picture larger" onClick={p.onView}>
                          <Picture entry={e()} role="preview" again={again()} onState={setState} />
                        </button>
                      </Show>
                    </div>
                    <Show when={state() === "failed" || (state() === "pending" && e().media)}>
                      <p class="dim">
                        {state() === "failed" ? "The preview could not be shown. The file itself is not affected."
                          : "Preview pending: waiting for a device that can make it. The file itself is complete."}
                      </p>
                      <Show when={state() === "failed"}><button class="btn" onClick={() => setAgain((n) => n + 1)}>Try again</button></Show>
                    </Show>
                  </Show>
                }>
                  <Player entry={e()} />
                </Show>
                </Show>
                </Show>
              </div>
              <div class="actions">
                <Show when={PLAYS.test(e().name)}>
                  <button class="btn" onClick={() => setPlaying(!playing())}>{playing() ? "Stop" : "Play"}</button>
                </Show>
                <button class="btn" onClick={() => void download(e())}>Download</button>
                <button class="btn" disabled={verifying() || offline()} onClick={() => void verify(e())}>{verifying() ? "Reading back…" : "Verify now"}</button>
                <button class="btn" onClick={p.onVersions}>{e().versions > 1 ? `${e().versions} versions` : "Versions"}</button>
              </div>
              <dl class="facts">
                <dt>Size</dt><dd>{size(facts[key(e())]?.size)}</dd>
                <dt>Modified</dt><dd>{when(facts[key(e())]?.mtimeMs)}</dd>
                <dt>Revision</dt><dd>{e().revision}</dd>
              </dl>
              <section class="section">
                <h3>Evidence</h3>
                <ul class="flags">
                  <For each={evidence(e())}>
                    {(f) => (
                      <li>
                        <span class="strip full"><Glyph flag={f} /></span>
                        <span><b>{f.label}</b>{f.mark === "filled" ? "" : f.mark === "hollow" ? ": no" : `: ${f.mark}`}<br /><span class="dim">{f.text}</span></span>
                      </li>
                    )}
                  </For>
                </ul>
              </section>
            </Show>
            <Show when={p.writable}>
              <div class="actions">
                <button class="btn" onClick={p.onRename}>Rename</button>
                <button class="btn" onClick={p.onMove}>Move</button>
                <button class="btn danger" onClick={p.onTrash}>Move to trash</button>
              </div>
            </Show>
          </div>
        )}
      </Show>
    </aside>
  );
}

interface Version {
  version: string;
  revision: number;
  at: number;
  device: string;
  size: number | null;
  purged: boolean;
  current: boolean;
  /** Its time and revision in the vault that it came from. */
  imported?: { at: number; revision: number };
}

export function Versions(p: { entry: Entry; onClose: () => void }) {
  const [list, { refetch }] = createResource(epoch, async () => (await core.call("versions", { id: p.entry.id })).versions as Version[]);
  const [busy, setBusy] = createSignal("");
  const [purge, setPurge] = createSignal<Version | null>(null);
  const restore = async (v: Version) => {
    setBusy(v.version);
    await attempt(async () => {
      await change("restoreItemVersion", { id: p.entry.id, version: v.version });
      say(`The version of revision ${v.revision} is current again. The history is kept.`);
    });
    setBusy("");
  };
  return (
    <Show when={!purge()} fallback={
      <Dialog title="Delete this version for good?" alert onClose={() => setPurge(null)} footer={
        <>
          <button class="btn" onClick={() => setPurge(null)}>Keep it</button>
          <button class="btn danger" disabled={!!busy()} onClick={async () => {
            const v = purge()!;
            setBusy(v.version);
            await attempt(async () => {
              await change("purgeItem", { id: p.entry.id, version: v.version });
              say(`The version of revision ${v.revision} was deleted for good.`);
            });
            setBusy("");
            setPurge(null);
          }}>{busy() ? "Deleting…" : "Delete for good"}</button>
        </>
      }>
        <p>This removes the version of {p.entry.name} from {written(purge()!).at}{purge()!.size === null ? "" : `, ${size(purge()!.size!)}`}. The other versions stay. It cannot be undone.</p>
        <p class="dim">The storage is freed later, by a cleanup and after a waiting period. Independent backups keep their copies until their own time ends, and copies that someone already downloaded stay.</p>
      </Dialog>
    }>
    <Dialog title={`Versions of ${p.entry.name}`} onClose={p.onClose} wide footer={<button class="btn" onClick={p.onClose}>Close</button>}>
      <Loaded of={list} retry={() => void refetch()}>
        <ul class="table">
          <For each={list.latest}>
            {(v) => (
              <li class="line">
                <span class="grow">
                  <span class="lead">{written(v).at}</span>
                  <br />
                  <span class="small dim">{written(v).from}{v.purged ? ", deleted for good" : v.size === null ? ", unreadable" : `, ${size(v.size)}`}</span>
                </span>
                <Show when={v.current}><b>Current</b></Show>
                <Show when={checked[`${p.entry.id}/${v.version}`]?.ok}><span class="small dim">verified</span></Show>
                <Show when={!v.purged}>
                  <button class="btn" onClick={() => void download(p.entry, v.version)}>Download</button>
                  <Show when={!v.current && vault()?.contribute}>
                    <button class="btn" disabled={!!busy() || offline()} onClick={() => void restore(v)}>{busy() === v.version ? "Restoring" : "Make current"}</button>
                  </Show>
                  <Show when={!v.current && vault()?.owner}>
                    <button class="btn danger" disabled={!!busy() || offline()} aria-label={`Delete the version of revision ${v.revision} for good`} onClick={() => setPurge(v)}>Delete</button>
                  </Show>
                </Show>
              </li>
            )}
          </For>
        </ul>
        <Show when={list.latest?.length === 1}><p class="dim">Only the current version exists.</p></Show>
        <p class="small dim">Making an older version current adds a revision. No version is lost.</p>
      </Loaded>
    </Dialog>
    </Show>
  );
}
