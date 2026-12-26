// The upper half for a file: its preview or player, the details with evidence
// and actions, and the version history.

import { batch, createEffect, createMemo, createResource, createSignal, For, on, onCleanup, Show, type JSX } from "solid-js";
import type { Entry } from "../core/types";
import type { CoreError } from "../core/client";
import * as streams from "../core/streams";
import { convertible, type Lines } from "../core/lent";
import { Lend } from "./Lend";
import { Dialog, evidence, Glyph, Icon, IconButton, kindOf, kindWord, Loaded, Part, Strip, type Choice } from "./parts";
import { Picture } from "./Picture";
import { FolderStorage } from "./FolderStorage";
import { isPdf, isText, PdfView, TextView } from "./Read";
import { attempt, change, checked, core, download, epoch, facts, fail, key, note, offline, say, setChecked, vault, wantFacts } from "./store";
import { clock, plain, plural, size, when, written } from "./format";

const PLAYS = /\.(mp4|m4v|mov|webm|mkv|avi|mts|m2ts|3gp|wmv|flv|mpg|mpeg|vob|mp3|m4a|flac|ogg|opus|wav)$/i;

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

/** The qualities to choose from, with the copy that holds each. */
const QUALITIES = [[0, "Original", "original"], [720, "720p", "copy"], [360, "360p", "low"]] as const;
const LINES: Record<streams.Wanted, 0 | Lines> = { original: 0, copy: 720, low: 360 };
const NO_COPY = "There is no smaller copy yet. A computer of this vault with FFmpeg makes it.";
/** The browser says that the person saves data, or that the line is slow. */
const slow = () => {
  const c = (navigator as { connection?: { saveData?: boolean; effectiveType?: string } }).connection;
  return !!c?.saveData || /2g/.test(c?.effectiveType ?? "");
};

type Has = Record<streams.Wanted | "small" | "fine", boolean>;

function Player(p: { entry: Entry }) {
  let video: HTMLVideoElement | undefined;
  const [src, setSrc] = createSignal("");
  const [error, setError] = createSignal("");
  const [wanted, setWanted] = createSignal<streams.Wanted>(slow() ? "low" : "copy");
  const [playing, setPlaying] = createSignal<{ playing: streams.Wanted; has: Has; plan: streams.Plan }>();
  /** The person agreed that the server converts this version, from a place on. */
  const [lent, setLent] = createSignal<{ version: string; lines: Lines; from: number }>();
  /** The quality that the question is about. */
  const [asks, setAsks] = createSignal<Lines>();
  const [has, setHas] = createSignal<Has>();
  /** What the server sends, while it does. */
  const [served, setServed] = createSignal<{ width: number; height: number }>();
  /** Why the server stopped, beside the player that goes on without it. */
  const [ended, setEnded] = createSignal("");
  const [able] = createResource(() => p.entry.media === "video-poster" && !offline(), (yes) => yes && convertible(core));
  let gone = false;
  let release = () => {};
  /** What the page does for a file that the browser does not play itself. */
  const [repacked, setRepacked] = createSignal<string>();
  let bytes: (() => ReturnType<typeof streams.ranges>) | undefined;
  /** The browser refuses the file as it is, or plays it without its sound.
   *  The page then repacks it, and converts what has no decoder here. */
  const refused = async (silent = false) => {
    const file = bytes?.();
    bytes = undefined;
    const failed = () => !silent && setError("This browser cannot decode this format. The file is intact; download it to play it.");
    if (!file || !video) return failed();
    const now = src();
    try {
      const { play } = await import("../core/repack");
      let url = now;
      const r = await play(file, video, { silent, error: () => ((silent = false), src() === url && failed()), words: (w) => src() === url && setRepacked(w) });
      url = r.url;
      if (src() !== now) return r.stop();
      const before = release;
      release = () => (r.stop(), before());
      setRepacked(r.words);
      setSrc(r.url);
    } catch {
      if (src() === now) failed();
    }
  };
  /** A browser plays pictures also when it cannot decode the sound. */
  const listen = () => {
    const v = video as (HTMLVideoElement & { mozHasAudio?: boolean; webkitAudioDecodedByteCount?: number }) | undefined;
    if (!v || !bytes || p.entry.media !== "video-poster" || v.currentTime < 0.5) return;
    if (v.mozHasAudio === false || v.webkitAudioDecodedByteCount === 0) void refused(true);
    else bytes = undefined;
  };
  const version = createMemo(() => p.entry.version);
  /** Another quality goes on at this place, once its player is there. */
  let next = 0;
  let goOn = 0;
  createEffect(on(version, () => ((next = goOn = 0), setHas()), { defer: true }));
  /** A browser can miss a place that it is sent to before it knows the file,
   *  so this looks again until it is there. */
  const resume = () => {
    if (!goOn || !video || video.seeking) return;
    const to = Math.min(goOn, (video.duration || Infinity) - 0.5);
    if (Math.abs(video.currentTime - to) < 2) goOn = 0;
    else video.currentTime = to;
  };
  const shown = () => lent()?.lines ?? (playing() && LINES[playing()!.playing]);
  /** What plays, from where, and who can read it. */
  const words = createMemo(() => {
    const [to, got, now] = [lent(), served(), playing()];
    if (to) return got ? `Converted live by the server, ${got.width} by ${got.height}. It can read this video until you stop or choose Original.` : "";
    const why = ended() && `${ended()} `;
    if (!now || error()) return why;
    const { plan } = now;
    return why + (now.playing === "original" ? "Original, " : `Smaller copy, ${plan.width} by ${plan.height}, `)
      + `${size(plan.size)}. Every part is verified before the player gets it. ${repacked() ?? ""}`;
  });
  /** Where the player is. What is over begins anew. */
  const place = () => (video && !video.ended && video.currentTime < video.duration - 1 ? video.currentTime : 0);
  const choose = (lines: 0 | Lines) => {
    const [, , form] = QUALITIES.find((q) => q[0] === lines)!;
    const from = goOn || place();
    if (!has()?.[form]) {
      if (!lent()) return setAsks(lines as Lines);
      return setLent({ version: version()!, lines: lines as Lines, from });
    }
    next = from;
    batch(() => (setEnded(""), setLent(), setWanted(form)));
  };
  /** The server converts it. A video that was left meanwhile is taken back. */
  const serve = async (to: NonNullable<ReturnType<typeof lent>>) => {
    const failed = (why: string) => lent() === to && (setEnded(why), setLent());
    try {
      const [{ lend }, { roll }] = await Promise.all([import("../core/lent"), import("../core/repack")]);
      const got = await lend(core, p.entry.id, to.version, to.lines);
      if (gone || lent() !== to || version() !== to.version) return got.tape.close();
      release = got.tape.close;
      setServed(got);
      const r = roll(got.tape, video!, { error: () => failed("The server no longer sends this video. It forgets a video after a pause of a few minutes.") }, to.from, true);
      release = r.stop;
      setSrc(r.url);
    } catch (e) {
      failed((e as Error).message);
    }
  };
  createEffect(
    on(
      [version, wanted, lent],
      async ([version, whole, to]) => {
        goOn = 0;
        setServed();
        setSrc("");
        release();
        release = () => {};
        bytes = undefined;
        setRepacked();
        setError("");
        setPlaying();
        if (to?.version === version) return serve(to!);
        const s = await attempt(() => streams.playable(core, p.entry.id, version!, whole));
        if (gone || lent() !== to) return s?.release();
        if (!s) return setError("This browser cannot play from the vault. Download the file to play it.");
        release = s.release;
        if (s.playing === "original") bytes = s.bytes;
        setHas(s.has);
        setPlaying(s);
        goOn = next;
        next = 0;
        setSrc(s.url);
      },
    ),
  );
  onCleanup(() => ((gone = true), release()));
  return (
    <>
    <Show when={!error()} fallback={<p class="dim">{error()}</p>}>
      <Show when={src() || served()} fallback={<p class="dim">{lent() ? "The server opens the video…" : "Opening…"}</p>}>
        <video
          ref={video}
          src={src() || undefined}
          controls
          preload="metadata"
          aria-label={p.entry.name}
          onError={() => void refused()}
          onTimeUpdate={() => (listen(), resume())}
          onCanPlay={resume}
          onLoadedMetadata={() => goOn && (resume(), void video?.play().catch(() => {}))}
        />
      </Show>
    </Show>
    <Show when={p.entry.media === "video-poster" && src() && !error()}>
      <Scrub entry={p.entry} onSeek={(t) => video && (video.currentTime = t)} />
    </Show>
    <Show when={asks()}>
      {(lines) => <Lend lines={lines()} onClose={() => setAsks()} onYes={() => {
        const to = { version: version()!, lines: lines(), from: place() };
        batch(() => (setAsks(), setEnded(""), setLent(to)));
      }} />}
    </Show>
    <Show when={p.entry.media === "video-poster" ? has() : playing()}>
      <div class="quality">
        <Show when={p.entry.media === "video-poster" && !(has()?.fine && has()?.small && shown() === 0)}>
          <div class="seg words" role="group" aria-label="Quality">
            <For each={QUALITIES.filter(([lines]) => shown() === lines || !(lines === 720 ? has()?.fine : lines === 360 && has()?.small))}>
              {([lines, name, form]) => {
                const may = () => shown() === lines || !!has()?.[form] || !!able();
                return <button type="button" aria-pressed={shown() === lines} disabled={!may()} title={may() ? undefined : NO_COPY} onClick={() => shown() !== lines && choose(lines)}>{name}</button>;
              }}
            </For>
          </div>
        </Show>
        <p class="small dim" role="status">
          {words()}
        </p>
      </div>
    </Show>
    </>
  );
}

/** The file itself: its picture, pages, words or player. */
export function Look(p: {
  entry: Entry;
  /** Larger than what fits. */
  big: boolean;
  playing: boolean;
  /** Shows it over the whole window. */
  onView?: () => void;
  onState?: (s: string) => void;
}) {
  const e = () => p.entry;
  const [state, setState] = createSignal("");
  const [again, setAgain] = createSignal(0);
  // A folder that is read again gives new entries of the same versions, and
  // that stops no player.
  const version = createMemo(() => p.entry.version);
  const said = (s: string) => (setState(s), p.onState?.(s));
  createEffect(on(version, () => said("")));
  // Another device makes the preview, and nothing tells when it is there.
  createEffect(() => {
    again();
    if (state() !== "pending" || offline()) return;
    const t = setTimeout(() => setAgain((n) => n + 1), 5000);
    onCleanup(() => clearTimeout(t));
  });
  const reads = () => isPdf(e().name) || isText(e().name);
  const role = () => (e().media === "image-previews" ? "preview" : "poster");
  return (
    <div class="show" classList={{ reads: reads(), big: p.big && (reads() || state() === "ready"), plays: p.playing }}>
      <Show when={!isPdf(e().name)} fallback={<PdfView entry={e()} />}>
        <Show when={!isText(e().name)} fallback={<TextView entry={e()} />}>
          <Show when={!p.playing} fallback={<Player entry={e()} />}>
            <Show when={e().media || PLAYS.test(e().name)} fallback={<p>This kind of file has no preview.</p>}>
              {/* The picture stays, though out of sight: it asks again. */}
              <div class="held" hidden={!["ready", ""].includes(state())}>
                <Show when={p.onView} fallback={<Picture entry={e()} role={role()} again={again()} onState={said} />}>
                  <button class="larger" aria-label="Show the picture larger" title="Full screen (Space)" onClick={p.onView}>
                    <Picture entry={e()} role={role()} again={again()} onState={said} />
                  </button>
                </Show>
              </div>
              <Show when={state() === "failed" || (state() === "pending" && e().media)}>
                <p>
                  {state() === "failed" ? "The preview could not be shown. The file itself is not affected."
                    : "Preview pending: waiting for a device that can make it. The file itself is complete."}
                </p>
                <Show when={state() === "failed"}><button class="btn" onClick={() => setAgain((n) => n + 1)}>Try again</button></Show>
              </Show>
            </Show>
          </Show>
        </Show>
      </Show>
    </div>
  );
}

/** One file with its name and what can be done with the view of it. The end
 *  of the heading opens the whole window or closes it. */
export function FileStage(p: {
  list: Entry[];
  at: string;
  big: boolean;
  onBig: (big: boolean) => void;
  onGo: (id: string) => void;
  /** Before the name: the way back on a narrow window. */
  before?: JSX.Element;
  /** In the place of the name, while it is changed. */
  field?: JSX.Element;
  title?: object;
  download?: boolean;
  onView?: () => void;
  onClose?: () => void;
}) {
  const index = createMemo((last: number) => {
    const i = p.list.findIndex((e) => e.id === p.at);
    return i < 0 ? Math.min(last, p.list.length - 1) : i;
  }, 0);
  const entry = () => p.list[index()] as Entry | undefined;
  const beside = () => (entry()?.media === "image-previews" ? [p.list[index() - 1], p.list[index() + 1]].filter((e) => e?.media === "image-previews") : []);
  const step = (n: number) => {
    const to = p.list[index() + n];
    if (to) p.onGo(to.id);
  };
  const [state, setState] = createSignal("");
  const [playing, setPlaying] = createSignal(false);
  createEffect(on(createMemo(() => entry()?.version), () => setPlaying(false)));
  const larger = () => !!entry() && (isPdf(entry()!.name) || isText(entry()!.name) || (state() === "ready" && !playing()));
  return (
    <div class="stage" onKeyDown={(e) => {
      if (!p.onClose || (e.target as HTMLElement).closest("video, input")) return;
      const n = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -1, ArrowDown: 1 }[e.key];
      if (n) step(n);
      else if (e.key === " " && !(e.target as HTMLElement).closest("button")) p.onClose();
      else return;
      e.preventDefault();
    }}>
      <header class="top">
        {p.before}
        <Show when={!p.field} fallback={<div class="grow">{p.field}</div>}>
          <h2 {...p.title} class="grow cut" title={entry()?.name}>{entry()?.name}</h2>
        </Show>
        <Show when={p.download}><button class="btn" aria-label="Download" onClick={() => entry() && void download(entry()!)}><Icon name="download" /><span class="label-wide">Download</span></button></Show>
        <Show when={entry() && PLAYS.test(entry()!.name)}>
          <button class="btn mid" onClick={() => setPlaying(!playing())}>{playing() ? "Stop" : "Play"}</button>
        </Show>
        <Show when={larger()}><button class="btn mid" aria-pressed={p.big} onClick={() => p.onBig(!p.big)}>{p.big ? "Fit" : "Enlarge"}</button></Show>
        <span class="pos" role={p.onClose ? "status" : undefined}>{index() + 1} of {p.list.length}</span>
        <span class="pair">
          <IconButton icon="left" label="Previous file" disabled={index() <= 0} onClick={() => step(-1)} />
          <IconButton icon="right" label="Next file" disabled={index() >= p.list.length - 1} onClick={() => step(1)} />
        </span>
        <Show when={p.onView}><button class="btn wide" onClick={p.onView}>Full screen</button></Show>
        <Show when={p.onClose}><button class="btn wide" data-close title="Close full screen (Esc)" onClick={p.onClose}>Close</button></Show>
      </header>
      <Show when={entry()}>
        {(e) => <Look entry={e()} big={p.big} playing={playing()} onView={p.onView} onState={setState} />}
      </Show>
      <Show when={p.onClose}><div hidden><For each={beside()}>{(e) => <Picture entry={e} role="preview" />}</For></div></Show>
    </div>
  );
}

/** What is selected, its properties, and its actions below them. */
export function Details(p: {
  /** One item, or the open folder. */
  entry: Entry | null;
  /** The items that are selected together. */
  many: Entry[];
  /** The place that is open, when it is no folder with actions. */
  name: string;
  /** It is no folder, such as Recent. */
  place?: boolean;
  /** How many items the folder holds. */
  holds?: number;
  /** Results show and none is selected. */
  search?: JSX.Element;
  actions: Choice[];
  onAct: (id: string) => void;
}) {
  const [verifying, setVerifying] = createSignal(false);
  createEffect(() => wantFacts(p.entry ? [p.entry] : p.many));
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
  const file = () => (p.entry?.kind === "file" ? p.entry : null);
  const total = () => {
    const l = p.many.map((e) => (e.kind === "file" ? facts[key(e)]?.size : undefined));
    return l.every((n) => n !== undefined) ? l.reduce((a, n) => a! + n!, 0) : undefined;
  };
  return (
    <aside class="details" aria-label="Details">
      <Show when={!p.search} fallback={<Part title="Search" class="who">{p.search}</Part>}>
        <Part title={p.many.length ? "Selection" : file() ? "File" : p.place ? "Place" : "Folder"} class="who">
          <div class="id">
            <Show when={!p.many.length}><Icon name={p.entry ? kindOf(p.entry) : p.place ? "recent" : "folder"} /></Show>
            <h3 class="grow whole" title={p.entry?.name}>{p.many.length ? `${p.many.length} items selected` : (p.entry?.name ?? p.name)}</h3>
          </div>
          <Show when={file()}>{(e) => <><Strip flags={evidence(e())} full />
            <Show when={e().conflict}>
              <p class="stalled">Two devices changed this file at the same time, so this version is a file of its own. Compare the two, then rename or delete this one.</p>
            </Show></>}
          </Show>
        </Part>
        <Show when={file()} fallback={
          <Show when={p.many.length ? total() !== undefined : p.holds !== undefined}>
            <Part title="Properties" body="props">
              <dl class="facts">
                <Show when={p.many.length} fallback={<><dt>Contains</dt><dd>{plural(p.holds!, "item")}</dd></>}><dt>Total size</dt><dd>{size(total())}</dd></Show>
              </dl>
            </Part>
          </Show>
        }>
          {(e) => (
            <>
              <Part title="Properties" body="props">
                <dl class="facts">
                  <dt>Kind</dt><dd>{kindWord(e())}</dd>
                  <dt>Size</dt><dd>{size(facts[key(e())]?.size)}</dd>
                  <dt>Modified</dt><dd>{when(facts[key(e())]?.mtimeMs)}</dd>
                  <Show when={e().path}><dt>Folder</dt><dd>{e().path!.slice(0, -e().name.length - 1) || "Top of the vault"}</dd></Show>
                  <dt>Versions</dt><dd>{e().versions}</dd>
                  <dt>Revision</dt><dd>{e().revision}</dd>
                </dl>
              </Part>
              <Part title="Evidence">
                <ul class="flags">
                  <For each={evidence(e())}>
                    {(f) => (
                      <li>
                        <Glyph flag={f} />
                        <span><b>{f.label}</b>{f.mark === "filled" ? "" : f.mark === "hollow" ? ": no" : `: ${f.mark}`}<br /><span class="dim">{f.text}</span></span>
                      </li>
                    )}
                  </For>
                </ul>
                <button class="btn" disabled={verifying() || offline()} onClick={() => void verify(e())}>{verifying() ? "Reading back…" : "Verify now"}</button>
              </Part>
            </>
          )}
        </Show>
        <Show when={p.entry?.kind === "folder" || (!p.many.length && !file() && !p.place)}><FolderStorage folder={p.entry?.id ?? vault()!.root} /></Show>
        <Show when={p.actions.length}>
          <Part title="Actions" class="do" body="acts">
            <For each={p.actions}>
              {(a) => <button class="btn" classList={{ danger: a.danger }} onClick={() => p.onAct(a.id)}><Show when={a.id === "download"}><Icon name="download" /></Show>{a.label}</button>}
            </For>
          </Part>
        </Show>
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
      <Dialog title="Delete this version forever?" alert onClose={() => setPurge(null)} footer={
        <>
          <button class="btn" onClick={() => setPurge(null)}>Keep it</button>
          <button class="btn danger" disabled={!!busy()} onClick={async () => {
            const v = purge()!;
            setBusy(v.version);
            await attempt(async () => {
              await change("purgeItem", { id: p.entry.id, version: v.version });
              say(`The version of revision ${v.revision} was deleted forever.`);
            });
            setBusy("");
            setPurge(null);
          }}>{busy() ? "Deleting…" : "Delete forever"}</button>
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
                  <span class="small dim">{written(v).from}{v.purged ? ", deleted forever" : v.size === null ? ", unreadable" : `, ${size(v.size)}`}</span>
                </span>
                <Show when={v.current}><b>Current</b></Show>
                <Show when={checked[`${p.entry.id}/${v.version}`]?.ok}><span class="small dim">verified</span></Show>
                <Show when={!v.purged}>
                  <button class="btn" onClick={() => void download(p.entry, v.version)}>Download</button>
                  <Show when={!v.current && vault()?.contribute}>
                    <button class="btn" disabled={!!busy() || offline()} onClick={() => void restore(v)}>{busy() === v.version ? "Restoring" : "Make current"}</button>
                  </Show>
                  <Show when={!v.current && vault()?.owner}>
                    <button class="btn danger" disabled={!!busy() || offline()} aria-label={`Delete the version of revision ${v.revision} forever`} onClick={() => setPurge(v)}>Delete</button>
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
