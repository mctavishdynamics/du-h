// The player of a video or a sound: the pictures, and the deck below them with
// the filmstrip, the transport, the quality and what plays from where.

import { batch, createEffect, createMemo, createResource, createSignal, For, Index, on, onCleanup, onMount, Show, type JSX } from "solid-js";
import type { Entry } from "../core/types";
import * as streams from "../core/streams";
import { convertible, SONG, type Lines } from "../core/lent";
import { Lend } from "./Lend";
import { Icon, kindOf } from "./parts";
import { attempt, core, offline } from "./store";
import { clock, size } from "./format";

type Sheet = { url: string; width: number; height: number; stepMs: number; columns: number; pictures: number; durationMs: number };
type Has = Record<streams.Wanted | "small" | "fine", boolean>;

/** The qualities to choose from, with the copy that holds each. */
const QUALITIES = [[0, "Original", "original"], [720, "720p", "copy"], [360, "360p", "low"]] as const;
/** A song has no stored copy: only the server makes the smaller form. */
const SONGS = [[0, "Original", "original"], [SONG, `${SONG}k`, "low"]] as const;
const LINES: Record<streams.Wanted, 0 | Lines> = { original: 0, copy: 720, low: 360 };
const NO_COPY = "There is no smaller copy yet. A computer of this vault with FFmpeg makes it.";
const NO_SERVER = "This server does not convert songs, or cannot be asked now.";
const FINE = "The original is as small as this already.";
/** The browser says that the person saves data, or that the line is slow. */
const slow = () => {
  const c = (navigator as { connection?: { saveData?: boolean; effectiveType?: string } }).connection;
  return !!c?.saveData || /2g/.test(c?.effectiveType ?? "");
};

// The next video is as loud as this one.
const [volume, setVolume] = createSignal(1);
const [muted, setMuted] = createSignal(false);

/** One small picture of a sheet, so high. */
function Cell(p: { sheet: Sheet; at: number; high: number }) {
  const by = () => p.high / p.sheet.height;
  const n = () => Math.max(0, Math.min(p.sheet.pictures - 1, Math.floor(p.at)));
  return (
    <span class="cell" style={{
      width: `${p.sheet.width * by()}px`,
      height: `${p.high}px`,
      "background-image": `url(${p.sheet.url})`,
      "background-size": `${p.sheet.columns * p.sheet.width * by()}px auto`,
      "background-position": `-${(n() % p.sheet.columns) * p.sheet.width * by()}px -${Math.floor(n() / p.sheet.columns) * p.high}px`,
    }} />
  );
}

/** The time of the video as a row of its own pictures, or as a plain line
 *  while there are none. The place under the pointer shows larger. */
function Film(p: { song: boolean; sheet?: Sheet; at: number; long: number; onSeek: (seconds: number) => void }) {
  let box: HTMLDivElement | undefined;
  const [room, setRoom] = createSignal({ width: 0, height: 0 });
  /** The place under the pointer, and the one that is being dragged to. */
  const [over, setOver] = createSignal<number>();
  const [aim, setAim] = createSignal<number>();
  onMount(() => {
    const seen = new ResizeObserver(([e]) => setRoom({ width: e.contentRect.width, height: e.contentRect.height }));
    seen.observe(box!);
    onCleanup(() => seen.disconnect());
  });
  const at = () => aim() ?? p.at;
  const part = () => (p.long > 0 ? Math.min(1, at() / p.long) : 0);
  const cells = createMemo(() => {
    const s = p.sheet;
    if (!s || !room().height) return 0;
    return Math.max(1, Math.round(room().width / ((room().height * s.width) / s.height)));
  });
  /** Which picture of the sheet is that of a place. */
  const nth = (seconds: number) => (p.sheet ? (seconds * 1000) / p.sheet.stepMs : 0);
  const peek = () => aim() ?? over();
  return (
    <div class="film scrub" classList={{ plain: !p.sheet }} ref={box} onPointerLeave={() => setOver()}>
      <Show when={p.sheet} fallback={<div class="rail"><i style={{ width: `${part() * 100}%` }} /></div>}>
        {(s) => (
          <div class="cells" aria-hidden="true">
            <Index each={Array.from({ length: cells() })}>
              {(_, i) => <span class="frame"><Cell sheet={s()} at={nth(((i + 0.5) / cells()) * p.long)} high={room().height} /></span>}
            </Index>
            <i class="veil" style={{ left: `${part() * 100}%` }} />
          </div>
        )}
      </Show>
      <i class="needle" style={{ left: `${part() * 100}%` }} />
      <Show when={peek() !== undefined && p.long > 0}>
        <div class="moment" style={{ "--at": `${(peek()! / p.long) * 100}%`, "--half": `${(p.sheet?.width ?? 48) / 2}px` }}>
          <Show when={p.sheet}>{(s) => <Cell sheet={s()} at={nth(peek()!)} high={s().height} />}</Show>
          <span class="when">{clock(peek()!)}</span>
        </div>
      </Show>
      <input
        type="range"
        aria-label={p.song ? "Place in the sound" : "Place in the video"}
        aria-valuetext={`${clock(at())} of ${clock(p.long)}`}
        min={0}
        max={p.long || 1}
        step="any"
        disabled={!p.long}
        value={at()}
        onPointerMove={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          setOver(Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * p.long);
        }}
        onKeyDown={(e) => {
          const by = { ArrowLeft: -5, ArrowDown: -5, ArrowRight: 5, ArrowUp: 5, PageDown: -30, PageUp: 30 }[e.key];
          if (!by) return;
          e.preventDefault();
          e.stopPropagation();
          p.onSeek(Math.max(0, Math.min(p.long, p.at + by)));
        }}
        // A video goes there when the pointer lets go, and not at every place
        // on the way.
        onInput={(e) => setAim(Number(e.currentTarget.value))}
        onChange={(e) => {
          p.onSeek(Number(e.currentTarget.value));
          setAim();
        }}
      />
    </div>
  );
}

/** Only one video or sound plays at a time. */
let current: HTMLVideoElement | undefined;
const alone = (v: HTMLVideoElement) => {
  if (current !== v) current?.pause();
  current = v;
};

const key = (icon: string, label: string, act: () => void, more?: { off?: boolean; why?: string; class?: string }) => (
  <button type="button" class={`btn icon ${more?.class ?? ""}`} aria-label={label} title={more?.why ?? label} disabled={more?.off} onClick={act}><Icon name={icon} /></button>
);

export function Player(p: {
  entry: Entry;
  /** What shows before it plays. */
  poster: JSX.Element;
  onPlaying?: (playing: boolean) => void;
  /** Takes the keys of the view around it. */
  onKeys?: (keys: (e: KeyboardEvent) => boolean) => void;
}) {
  let video: HTMLVideoElement | undefined;
  let box: HTMLDivElement | undefined;
  const moves = p.entry.media === "video-poster";
  const version = p.entry.version!;
  const qualities = moves ? QUALITIES : SONGS;
  const [started, setStarted] = createSignal(false);
  /** The person wants it to go on. */
  const [goes, setGoes] = createSignal(false);
  const [waits, setWaits] = createSignal(false);
  const [now, setNow] = createSignal(0);
  const [length, setLength] = createSignal(0);
  const [src, setSrc] = createSignal("");
  const [error, setError] = createSignal("");
  const [wanted, setWanted] = createSignal<streams.Wanted>(slow() ? "low" : "copy");
  const [playing, setPlaying] = createSignal<{ playing: streams.Wanted; has: Has; plan: streams.Plan }>();
  /** The person agreed that the server converts this version, from a place on. */
  const [lent, setLent] = createSignal<{ lines: Lines; from: number }>();
  /** The quality that the question is about. */
  const [asks, setAsks] = createSignal<Lines>();
  const [has, setHas] = createSignal<Has>();
  /** What the server sends, while it does. */
  const [served, setServed] = createSignal<{ width: number; height: number }>();
  /** Why the server stopped, beside the player that goes on without it. */
  const [ended, setEnded] = createSignal("");
  const [able] = createResource(() => !offline(), (yes) => yes && convertible(core));
  const [sheet, setSheet] = createSignal<Sheet>();
  let gone = false;
  let release = () => {};
  /** The original as this page reads it, while the browser has not refused it. */
  let bytes: (() => ReturnType<typeof streams.ranges>) | undefined;
  /** What the page says about a file that it repacks. */
  const [repacked, setRepacked] = createSignal<string>();

  // Without a sheet there is a plain line. Another computer makes the sheet
  // and the copies, and nothing tells when they are there.
  onMount(() => {
    if (!moves) return;
    const c = new AbortController();
    let url = "";
    let timer = 0;
    const look = async () => {
      const sheets = async () => {
        if (url) return true;
        const r = await core.sidecar(p.entry.id, version, "scrub", c.signal);
        if (c.signal.aborted || r.ok.state !== "ready") return r.ok.state !== "pending";
        if (!(r.ok.pictures > 0)) return true;
        url = URL.createObjectURL(new Blob([r.data as BlobPart], { type: "image/jpeg" }));
        setSheet({ url, ...r.ok });
        return true;
      };
      const all = async () => {
        const { has } = await streams.copies(core, p.entry.id, version);
        if (!gone) setHas(has);
        return (has.copy || has.fine) && (has.low || has.small);
      };
      const done = offline() ? [false] : await Promise.all([sheets().catch(() => false), all().catch(() => false)]);
      if (!gone && done.includes(false)) timer = window.setTimeout(look, 15000);
    };
    void look();
    onCleanup(() => (clearTimeout(timer), c.abort(), URL.revokeObjectURL(url)));
  });

  /** The browser refused the file, or it plays without the sound (`silent`).
   *  The page then repacks it, and converts what has no decoder here. */
  const refused = async (silent = false) => {
    const file = bytes?.();
    bytes = undefined;
    const failed = () => !silent && setError("This browser cannot decode this format. The file is intact; download it to play it.");
    if (!file || !video) return failed();
    const was = src();
    try {
      const { play } = await import("../core/repack");
      let url = was;
      const r = await play(file, video, { silent, song: !moves, error: () => ((silent = false), src() === url && failed()), words: (w) => src() === url && setRepacked(w) });
      url = r.url;
      if (src() !== was) return r.stop();
      const before = release;
      release = () => (r.stop(), before());
      setRepacked(r.words);
      setSrc(r.url);
    } catch {
      if (src() === was) failed();
    }
  };
  /** A browser plays pictures also when it cannot decode the sound. */
  const listen = () => {
    const v = video as (HTMLVideoElement & { mozHasAudio?: boolean; webkitAudioDecodedByteCount?: number }) | undefined;
    if (!v || !bytes || !moves || v.currentTime < 0.5) return;
    if (v.mozHasAudio === false || v.webkitAudioDecodedByteCount === 0) void refused(true);
    else bytes = undefined;
  };
  /** Another quality goes on at this place, once its player is there. */
  let next = 0;
  let goOn = 0;
  /** A browser can miss a place that it is sent to before it knows the file,
   *  so this looks again until it is there. */
  const resume = () => {
    if (!goOn || !video || video.seeking) return;
    const to = Math.min(goOn, (video.duration || Infinity) - 0.5);
    if (Math.abs(video.currentTime - to) < 2) goOn = 0;
    else video.currentTime = to;
  };
  /** The quality that plays, or that would. */
  const shown = () => lent()?.lines ?? (playing() ? LINES[playing()!.playing] : wanted() === "low" && has()?.low ? 360 : has()?.copy ? 720 : 0);
  /** What plays, from where, and who can read it. */
  const words = createMemo(() => {
    const [to, got, is] = [lent(), served(), playing()];
    if (to) {
      const [it, form] = moves ? ["video", `${got?.width} by ${got?.height}`] : ["song", `${SONG} kbit/s`];
      return got ? `Converted live by the server, ${form}. It can read this ${it} until you choose Original or leave it.` : `The server opens the ${it}…`;
    }
    const why = ended() && `${ended()} `;
    if (error()) return why;
    if (!is) return why + (started() ? "Opening…" : !moves || !has() ? "" : shown() ? "Plays the smaller copy." : "Plays the original.");
    const { plan } = is;
    return why + (is.playing === "original" ? "Original, " : `Smaller copy, ${plan.width} by ${plan.height}, `)
      + `${size(plan.size)}. Every part is verified before the player gets it. ${repacked() ?? ""}`;
  });
  /** Where the player is. What is over begins anew. */
  const place = () => goOn || next || (video?.isConnected && !video.ended && video.currentTime < video.duration - 1 ? video.currentTime : 0);
  const begin = () => batch(() => (setGoes(true), setStarted(true)));
  const choose = (lines: 0 | Lines) => {
    const form = qualities.find((q) => q[0] === lines)![2];
    if (lines && (!moves || !has()?.[form])) {
      if (!lent()) return setAsks(lines);
      return batch(() => (setGoes(true), setLent({ lines, from: place() })));
    }
    next = place();
    batch(() => (setEnded(""), setLent(), setWanted(form), begin()));
  };
  const toggle = () => {
    if (error()) return;
    if (!started()) return begin();
    const on = !goes();
    setGoes(on);
    if (on) void video?.play().catch(() => setGoes(false));
    else video?.pause();
  };
  const seek = (to: number) => {
    setNow(to);
    if (!started() || !video?.isConnected || !(video.readyState > 0)) {
      next = to;
      return void (started() || begin());
    }
    goOn = 0;
    video.currentTime = Math.min(to, video.duration || to);
  };
  /** The server converts it. A video that was left meanwhile is taken back. */
  const serve = async (to: NonNullable<ReturnType<typeof lent>>) => {
    const failed = (why: string) => {
      if (lent() !== to) return;
      next = place() || to.from;
      batch(() => (setEnded(why), setLent()));
    };
    try {
      const [{ lend }, { roll }] = await Promise.all([import("../core/lent"), import("../core/repack")]);
      const got = await lend(core, p.entry.id, version, to.lines);
      if (gone || lent() !== to) return got.tape.close();
      release = got.tape.close;
      setServed(got);
      const from = next || to.from;
      next = 0;
      const r = roll(got.tape, video!, { error: () => failed(`The server no longer sends this ${moves ? "video" : "song"}. It forgets a file after a pause of a few minutes.`) }, from, true);
      release = r.stop;
      setSrc(r.url);
    } catch (e) {
      failed((e as Error).message);
    }
  };
  createEffect(
    on(
      [started, wanted, lent],
      async ([go, form, to]) => {
        if (!go) return;
        goOn = 0;
        batch(() => (setServed(), setSrc(""), setWaits(false)));
        release();
        release = () => {};
        bytes = undefined;
        batch(() => (setRepacked(), setError(""), setPlaying()));
        if (to) return serve(to);
        const s = await attempt(() => streams.playable(core, p.entry.id, version, form));
        if (gone || lent() !== to || wanted() !== form) return s?.release();
        if (!s) return setError("This browser cannot play from the vault. Download the file to play it.");
        release = s.release;
        if (s.playing === "original") bytes = s.bytes;
        batch(() => (setHas(s.has), setPlaying(s)));
        goOn = next;
        next = 0;
        setSrc(s.url);
      },
    ),
  );
  createEffect(() => p.onPlaying?.(started()));
  createEffect(() => {
    const [v, m] = [volume(), muted()];
    if (!src() && !served()) return;
    queueMicrotask(() => video && ((video.volume = v), (video.muted = m)));
  });
  onCleanup(() => ((gone = true), release()));

  // -- over the whole screen --
  const [whole, setWhole] = createSignal(false);
  /** Nothing moved for a while, so only the pictures show. */
  const [rests, setRests] = createSignal(false);
  let resting = 0;
  const stir = () => {
    clearTimeout(resting);
    setRests(false);
    if (whole()) resting = window.setTimeout(() => setRests(goes() && !box?.querySelector(".deck :focus-visible")), 3000);
  };
  const seen = () => (setWhole(document.fullscreenElement === box), stir());
  document.addEventListener("fullscreenchange", seen);
  onCleanup(() => (document.removeEventListener("fullscreenchange", seen), clearTimeout(resting)));
  const full = () => {
    // The keys are the player's again, and not those of the button.
    box?.focus({ preventScroll: true });
    if (document.fullscreenElement) return void document.exitFullscreen();
    if (box?.requestFullscreen) return void box.requestFullscreen().catch(() => {});
    // A telephone gives it only to the video itself.
    (video as HTMLVideoElement & { webkitEnterFullscreen?(): void } | undefined)?.webkitEnterFullscreen?.();
  };

  p.onKeys?.((e) => {
    if (e.ctrlKey || e.metaKey || e.altKey || asks()) return false;
    const on = e.target as HTMLElement;
    if (on.closest("input, textarea, select")) return false;
    if (e.key === " " && !on.closest("button")) toggle();
    else if (started() && e.key === "ArrowLeft") seek(Math.max(0, now() - 5));
    else if (started() && e.key === "ArrowRight") seek(Math.min(long(), now() + 5));
    else if (started() && e.key === "m") setMuted(!muted());
    else if (e.key === "f") full();
    else return false;
    stir();
    return true;
  });
  const long = () => length() || (sheet()?.durationMs ?? 0) / 1000;
  const quiet = () => muted() || volume() === 0;
  return (
    <div class="player" classList={{ rests: whole() && rests() }} ref={box} tabindex={-1} onPointerMove={stir}>
      <div class="show plays" onClick={() => (box?.focus({ preventScroll: true }), started() || toggle())}>
        <Show when={started()} fallback={
          <>
            {p.poster}
            <button type="button" class="go" aria-hidden="true" tabindex={-1}><Icon name="play" /></button>
          </>
        }>
          <Show when={!error()} fallback={<p>{error()}</p>}>
            <Show when={src() || served()}>
              <video
                ref={video}
                src={src() || undefined}
                preload="auto"
                playsinline
                aria-label={p.entry.name}
                onClick={toggle}
                onDblClick={full}
                onError={() => void refused()}
                onTimeUpdate={(e) => (listen(), resume(), !goOn && setNow(e.currentTarget.currentTime))}
                onDurationChange={(e) => Number.isFinite(e.currentTarget.duration) && setLength(e.currentTarget.duration)}
                onCanPlay={() => (setWaits(false), resume())}
                onWaiting={() => setWaits(true)}
                onPlay={(e) => alone(e.currentTarget)}
                onPlaying={() => batch(() => (setWaits(false), setGoes(true)))}
                onSeeked={() => setWaits(false)}
                onPause={(e) => e.currentTarget.isConnected && e.currentTarget.readyState > 0 && src() && setGoes(false)}
                onLoadedMetadata={(e) => {
                  resume();
                  if (goes()) void e.currentTarget.play().catch(() => setGoes(false));
                }}
              />
            </Show>
            <Show when={!moves && src()}><span class="song"><Icon name={kindOf(p.entry)} /></span></Show>
            <Show when={waits() || (!src() && !served())}><span class="waits" role="status">Loading…</span></Show>
          </Show>
        </Show>
      </div>
      <Show when={asks()}>
        {(lines) => <Lend lines={lines()} onClose={() => setAsks()} onYes={() => {
          const to = { lines: lines(), from: place() };
          batch(() => (setAsks(), setEnded(""), setLent(to), begin()));
        }} />}
      </Show>
      <div class="deck" role="group" aria-label="Player">
        <Film song={!moves} sheet={sheet()} at={now()} long={long()} onSeek={seek} />
        <div class="keys">
          {key(goes() ? "pause" : "play", goes() ? "Pause" : "Play", toggle, { off: !!error() || (offline() && !started()), class: "start" })}
          {key(quiet() ? "mute" : "loud", quiet() ? "Sound on" : "Mute", () => (volume() ? setMuted(!muted()) : (setVolume(1), setMuted(false))))}
          <input class="volume" type="range" aria-label="Volume" min={0} max={100} value={quiet() ? 0 : volume() * 100} style={{ "--part": `${quiet() ? 0 : volume() * 100}%` }}
            onInput={(e) => batch(() => (setMuted(false), setVolume(Number(e.currentTarget.value) / 100)))} />
          <span class="time"><b>{clock(now())}</b><Show when={long()}><span class="all"> / {clock(long())}</span></Show></span>
          <p class="says" role="status" title={words()}>
            <Show when={words()}><i class="lamp" classList={{ read: !!lent() }} /></Show>
            <span>{words()}</span>
          </p>
          <div class="seg words quality" role="group" aria-label="Quality">
              <For each={qualities}>
                {([lines, name, form]) => {
                  const is = () => shown() === lines;
                  const may = () => is() || !lines || (moves && !!has()?.[form]) || !!able();
                  const why = () => (may() ? undefined : !moves ? NO_SERVER : (lines === 720 ? has()?.fine : has()?.small) ? FINE : NO_COPY);
                  return <button type="button" aria-pressed={is()} disabled={!may() || offline()} title={why()} onClick={() => (!is() || !started() || ended()) && choose(lines)}>{name}</button>;
                }}
              </For>
          </div>
          <Show when={moves}>{key(whole() ? "shrink" : "full", whole() ? "Leave full screen" : "Full screen", full)}</Show>
        </div>
      </div>
    </div>
  );
}
