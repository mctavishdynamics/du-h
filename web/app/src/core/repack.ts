// A video that the browser refuses as it is, taken apart and put into a
// container that it plays while it plays. A track that the browser can decode
// stays as it is. FFmpeg decodes any other one, and the encoder of the browser
// makes it into one that it knows. Everything happens in this page, on parts
// that were verified before.

import {
  ALL_FORMATS, AppendOnlyStreamTarget, AudioSample, AudioSampleSource, canEncodeAudio, canEncodeVideo, CustomSource,
  EncodedAudioPacketSource, EncodedPacket, EncodedPacketSink, EncodedVideoPacketSource, Input, Mp4OutputFormat, Output,
  QUALITY_HIGH, VideoSample, VideoSampleSource,
} from "mediabunny";
import type { Lib, Stream } from "../../../av/libav.mjs";
import { RATE, Reel } from "./decode.ts";

/** A file that is read in ranges. */
export interface Bytes {
  size: number;
  read(from: number, to: number): Promise<Uint8Array>;
}

export interface Tape {
  seconds: number;
  /** Only FFmpeg can open its container. */
  strange: boolean;
  /** What a media source gets. */
  type: string;
  /** Whether a track stays as it is, is converted, or is missing: "lost" is
   *  a sound that nothing here can play. */
  pictures: "same" | "made" | "none";
  sound: "same" | "made" | "none" | "lost";
  /** The time of each run starts at zero, and not at its place. */
  fresh?: boolean;
  /** The pieces of an MP4 from the key picture before a place on. */
  run(at: number): AsyncGenerator<Uint8Array<ArrayBuffer>>;
  close(): void;
}

export interface Means {
  supports(type: string): boolean;
  /** Loads FFmpeg. */
  lib?: () => Promise<Lib>;
  /** The file is only sound; a cover in it is no video. */
  song?: boolean;
  /** Pictures are made more slowly than they are shown. */
  onSlow?: () => void;
}

/** A track on its way into the output. */
interface Lane {
  /** The time of what comes next, in seconds of the file. */
  t?: number;
  push(): Promise<void>;
  close(): void;
  stop(): Promise<unknown>;
}
interface Track {
  /** Its codec, as a media source calls it. */
  words: string;
  made: boolean;
  /** Adds it to an output and starts it at a place. */
  lane(to: Output, at: number): Promise<Lane | undefined>;
  /** The key picture before a place. */
  key?(at: number): Promise<number>;
}

const join = (list: Uint8Array[]) => {
  const all = new Uint8Array(list.reduce((n, c) => n + c.length, 0));
  let at = 0;
  for (const c of list) all.set(c, at), (at += c.length);
  return all;
};
const mime = (...c: string[]) => `video/mp4; codecs="${c.join(", ")}"`;

async function lane<T>(from: AsyncGenerator<T>, time: (x: T) => number, add: (x: T) => Promise<void>, close: () => void): Promise<Lane> {
  let next = await from.next();
  return {
    get t() {
      return next.done ? undefined : time(next.value);
    },
    async push() {
      if (next.done) return;
      await add(next.value);
      next = await from.next();
    },
    close,
    stop: () => from.return(undefined),
  };
}

/** The profile of H.264, from the record of a container or from the stream. */
function avc(extra: Uint8Array | undefined, first: Uint8Array) {
  const hex = (b: Uint8Array) => `avc1.${[...b].map((x) => x.toString(16).padStart(2, "0")).join("")}`;
  if (extra?.[0] === 1 && extra.length > 6) return { codec: hex(extra.subarray(1, 4)), description: extra.slice() };
  for (const b of [extra, first])
    for (let i = 0; b && i + 7 < b.length; i++)
      if (!b[i] && !b[i + 1] && b[i + 2] === 1 && (b[i + 3] & 31) === 7) return { codec: hex(b.subarray(i + 4, i + 7)) };
}

export async function open(source: Bytes, means: Means): Promise<Tape> {
  // What the network takes is no work of this computer.
  let waited = 0;
  const file: Bytes = {
    size: source.size,
    async read(from, to) {
      const t = performance.now();
      try {
        return await source.read(from, to);
      } finally {
        waited += performance.now() - t;
      }
    },
  };
  const input = new Input({
    formats: ALL_FORMATS,
    source: new CustomSource({ getSize: () => file.size, read: (from, to) => file.read(from, to) }),
  });
  let lib: Promise<Lib> | undefined;
  const reels: Reel[] = [];
  const reel = async () => {
    if (!means.lib) throw new Error("no decoder");
    const r = await Reel.open(await (lib ??= means.lib()), file);
    reels.push(r);
    return r;
  };
  let first = 0;
  const shown = (t: number) => Math.max(0, t - first);

  /** A track as it is, out of a container that the page reads itself. */
  const same = async (): Promise<{ video?: Track; audio?: Track; heard: boolean } | undefined> => {
    if (!(await input.canRead())) return;
    const v = means.song ? null : await input.getPrimaryVideoTrack();
    const a = await input.getPrimaryAudioTrack();
    if (!v && !(means.song && a)) return;
    first = await input.getFirstTimestamp([v, a].filter((t) => !!t));
    const track = async (t: NonNullable<typeof v | typeof a>): Promise<Track | undefined> => {
      const codec = await t.getCodec();
      const words = codec && (await t.getCodecParameterString());
      const decoderConfig = words && (await t.getDecoderConfig());
      if (!words || !decoderConfig || !means.supports(mime(words))) return;
      const sink = new EncodedPacketSink(t);
      const start = async (at: number) => (t === v ? await sink.getKeyPacket(at) : await sink.getPacket(at)) ?? (await sink.getFirstPacket());
      return {
        words,
        made: false,
        key: async (at) => (await start(at))?.timestamp ?? at,
        async lane(to, at) {
          const from = await start(at);
          if (!from) return;
          let meta: object | undefined = { decoderConfig };
          let src: EncodedVideoPacketSource | EncodedAudioPacketSource;
          if (v && t === v) to.addVideoTrack((src = new EncodedVideoPacketSource(codec as "avc")), { rotation: await v.getRotation() });
          else to.addAudioTrack((src = new EncodedAudioPacketSource(codec as "aac")));
          return lane(sink.packets(from), (p) => p.timestamp, async (p) => {
            await src.add(p.clone({ timestamp: shown(p.timestamp) }), meta);
            meta = undefined;
          }, () => src.close());
        },
      };
    };
    return { video: v ? await track(v) : undefined, audio: a ? await track(a) : undefined, heard: !!a };
  };

  /** The pictures by way of FFmpeg. */
  const pictures = async (): Promise<Track> => {
    const r = await reel();
    const s = await r.track("video");
    if (!s) throw new Error("no pictures of a known form");
    if ((await r.codec(s)) === "h264") {
      const packets = await r.parcels(s, r.first);
      const one = (await packets?.next())?.value;
      await packets?.return(undefined);
      const about = await r.about(s);
      const known = one && avc(about.extradata, one.data);
      if (known && means.supports(mime(known.codec))) return parcels(r, s, { ...known, codedWidth: about.width, codedHeight: about.height });
    }
    for (const [codec, words] of [["avc", "avc1.64001f"], ["vp9", "vp09.00.31.08"], ["av1", "av01.0.05M.08"]] as const) {
      if (!means.supports(mime(words)) || !(await canEncodeVideo(codec, { width: 1280, height: 720, quality: QUALITY_HIGH }))) continue;
      return {
        words,
        made: true,
        async lane(to, at) {
          // The careful way of the others is slower than playing.
          const latencyMode = codec === "avc" ? "quality" : "realtime";
          const src = new VideoSampleSource({ codec, quality: QUALITY_HIGH, latencyMode, keyFrameInterval: 2, sizeChangeBehavior: "contain" });
          to.addVideoTrack(src);
          return lane(timed(begun(r.pictures(s, at), at)), (p) => p.t, async (p) => {
            const sample = new VideoSample(p.data, { format: "I420", codedWidth: p.width, codedHeight: p.height, timestamp: shown(p.t), duration: p.step });
            await src.add(sample);
            sample.close();
          }, () => src.close());
        },
      };
    }
    throw new Error("no encoder");
  };

  const parcels = (r: Reel, s: Stream, decoderConfig: { codec: string }): Track => ({
    words: decoderConfig.codec,
    made: false,
    async lane(to, at) {
      const from = await r.parcels(s, at);
      if (!from) return;
      let meta: object | undefined = { decoderConfig };
      const src = new EncodedVideoPacketSource("avc");
      to.addVideoTrack(src);
      return lane(from, (p) => p.t, async (p) => {
        await src.add(new EncodedPacket(p.data, p.key ? "key" : "delta", shown(p.t), p.step), meta);
        meta = undefined;
      }, () => src.close());
    },
  });

  /** A player waits at zero for a picture, so the first one is there. */
  async function* begun<T extends { t: number }>(from: AsyncGenerator<T>, at: number) {
    let begins = at < first + 0.01;
    for await (const p of from) {
      if (begins && p.t < first + 0.5) p.t = first;
      begins = false;
      yield p;
    }
  }

  /** Measures whether pictures are made as fast as they are shown. */
  async function* timed<T extends { step: number }>(from: AsyncGenerator<T>) {
    let [made, spent, told] = [0, 0, false];
    try {
      for (;;) {
        const [t, w] = [performance.now(), waited];
        const next = await from.next();
        if (next.done) return;
        spent += performance.now() - t - (waited - w);
        made += next.value.step * 1000;
        if (!told && made > 3000 && spent > made) (told = true), means.onSlow?.();
        yield next.value;
      }
    } finally {
      await from.return(undefined);
    }
  }

  /** The sound by way of FFmpeg. */
  const sounds = async (): Promise<Track | "none" | "lost"> => {
    const r = await reel();
    const s = await r.track("audio");
    if (!s) return "none";
    for (const [codec, words] of [["opus", "opus"], ["aac", "mp4a.40.2"]] as const) {
      if (!means.supports(mime(words)) || !(await canEncodeAudio(codec, { numberOfChannels: 2, sampleRate: RATE, quality: QUALITY_HIGH }))) continue;
      return {
        words,
        made: true,
        async lane(to, at) {
          const src = new AudioSampleSource({ codec, quality: QUALITY_HIGH });
          to.addAudioTrack(src);
          return lane(r.sounds(s, at), (x) => x.t, async (x) => {
            const sample = new AudioSample({ data: x.data, format: "f32", numberOfChannels: 2, sampleRate: RATE, timestamp: shown(x.t) });
            await src.add(sample);
            sample.close();
          }, () => src.close());
        },
      };
    }
    return "lost";
  };

  const close = () => {
    input.dispose();
    void lib?.then((l) => l.terminate?.(), () => {});
  };
  try {
    const own = await same().catch(() => undefined);
    const video = means.song ? undefined : own?.video ?? (await pictures());
    const other = own?.audio ?? (own && !own.heard ? "none" : await sounds().catch(() => "lost" as const));
    if (!own) first = reels[0].first;
    let audio = typeof other === "string" ? undefined : other;
    if (video && audio && !means.supports(mime(video.words, audio.words))) audio = undefined;
    if (!video && !audio) throw new Error("no sound of a known form");
    const seconds = own
      ? ((await input.getDurationFromMetadata()) ?? (await input.computeDuration())) - first
      : reels[0].seconds;

    let before = Promise.resolve();
    async function* run(at: number) {
      // FFmpeg does one thing at a time.
      const turn = before;
      let done = () => {};
      before = new Promise((r) => (done = r));
      await turn;
      let made: Uint8Array[] = [];
      const output = new Output({
        format: new Mp4OutputFormat({ fastStart: "fragmented", minimumFragmentDuration: 0.5 }),
        target: new AppendOnlyStreamTarget(new WritableStream({ write: (c) => void made.push(c.slice()) })),
      });
      const lanes: Lane[] = [];
      try {
        const start = (await video?.key?.(at + first)) ?? at + first;
        const pictures = await video?.lane(output, start);
        if (video && !pictures) throw new Error("no key picture");
        if (pictures) lanes.push(pictures);
        // The sound begins with the pictures, wherever they could begin.
        const sound = await audio?.lane(output, pictures?.t ?? start);
        if (sound) lanes.push(sound);
        await output.start();
        for (const l of lanes) if (l.t === undefined) l.close();
        for (;;) {
          const live = lanes.filter((l) => l.t !== undefined);
          if (!live.length) break;
          const l = live.reduce((a, b) => (b.t! < a.t! ? b : a));
          await l.push();
          if (l.t === undefined) l.close();
          if (made.length) {
            const out = join(made);
            made = [];
            yield out;
          }
        }
        await output.finalize();
        if (made.length) yield join(made);
      } finally {
        for (const l of lanes) await l.stop().catch(() => {});
        if (output.state === "pending" || output.state === "started") await output.cancel().catch(() => {});
        done();
      }
    }
    return {
      seconds, run, close, strange: !own,
      type: mime(...[video, audio].filter((t) => !!t).map((t) => t.words)),
      pictures: !video ? "none" : video.made ? "made" : "same",
      sound: audio ? (audio.made ? "made" : "same") : other === "none" ? "none" : "lost",
    };
  } catch (e) {
    close();
    throw e;
  }
}

/** Seconds that are kept ready ahead, and behind. */
const AHEAD = 30;
const BEHIND = 20;

type Sources = { ManagedMediaSource?: typeof MediaSource; MediaSource?: typeof MediaSource };

/** What the page says about a video that it changes. */
const words = (t: Tape) =>
  (t.pictures === "made" ? "This browser cannot decode this file, so this page converts it while it plays. "
    : t.sound === "made" ? (t.strange ? "This browser does not know its container, so this page repacks it and converts its sound. " : "This browser cannot decode its sound, so this page converts it. ")
      : "This browser does not know its container, so this page repacks it. ")
  + (t.sound === "lost" ? "Its sound cannot play here. " : "");
const SLOW = "This computer converts it more slowly than it plays, so it stops now and then. A smaller copy, made by a computer of this vault, plays without that. ";

/** Plays a file in a media element that refused it, or that played it
 *  without its sound. Throws when nothing can be done for it. */
export async function play(
  file: Bytes, video: HTMLVideoElement,
  on: { error(): void; words(w: string): void; silent?: boolean; song?: boolean },
) {
  const Source = source();
  let said = "";
  const tape = await open(file, {
    song: on.song,
    supports: (t) => Source.isTypeSupported(t),
    lib: async () => (await import("./av")).load(),
    onSlow: () => on.words(said + SLOW),
  });
  if (on.silent && tape.sound !== "made") {
    tape.close();
    throw new Error("nothing to add");
  }
  said = words(tape);
  // What played already goes on where it is.
  const from = on.silent ? video.currentTime : 0;
  const goes = !!on.silent && !video.paused;
  return { words: said, ...roll(tape, video, on, from, goes) };
}

const source = () => {
  // An iPhone has only the first.
  const { ManagedMediaSource, MediaSource } = globalThis as Sources;
  const Source = MediaSource ?? ManagedMediaSource;
  if (!Source) throw new Error("no media source");
  return Source;
};

/** Plays a tape in a media element, once that has the address. */
export function roll(tape: Tape, video: HTMLVideoElement, on: { error(): void }, from = 0, goes = false) {
  const Source = source();
  if (tape.fresh && !Source.isTypeSupported(tape.type)) throw new Error("no decoder");
  const media = new Source();
  const url = URL.createObjectURL(media);
  let turn = 0;
  let buffer: SourceBuffer;
  const sleep = () => new Promise((r) => setTimeout(r, 100));
  /** Until the browser took what it was given. */
  const idle = async () => {
    while (buffer.updating) await Promise.race([new Promise((r) => buffer.addEventListener("updateend", r, { once: true })), sleep()]);
  };
  const done = async (work: () => void) => {
    await idle();
    work();
    await idle();
  };
  /** Where a run begins of which nothing is ready yet. */
  let begins: number | undefined;
  /** The end of what is ready at the place where the video is. */
  const ready = () => {
    const { buffered, currentTime: at } = video;
    for (let i = 0; i < buffered.length; i++) if (buffered.start(i) <= at + 0.3 && at < buffered.end(i)) return buffered.end(i);
  };
  const go = async (at: number) => {
    const mine = ++turn;
    const gone = () => mine !== turn;
    begins = at;
    try {
      // Only one stretch is ready at a time, so what follows it is never
      // missing.
      await idle();
      if (gone()) return;
      if (media.readyState === "open") buffer.abort();
      await done(() => buffer.remove(0, Infinity));
      if (gone()) return;
      if (tape.fresh) {
        // At the very end there would be nothing to show.
        at = Math.max(0, Math.min(at, tape.seconds - 2));
        buffer.timestampOffset = at;
      }
      for await (const piece of tape.run(at)) {
        while (!gone() && (ready() ?? 0) - video.currentTime > AHEAD) await sleep();
        for (;;) {
          if (gone()) return;
          const old = video.currentTime - BEHIND;
          if (video.buffered.length && video.buffered.start(0) < old - BEHIND) await done(() => buffer.remove(0, old));
          if (gone()) return;
          try {
            await done(() => buffer.appendBuffer(piece));
            if (!gone() && video.buffered.length) begins = undefined;
            break;
          } catch (e) {
            // A long wait makes room.
            if ((e as Error).name !== "QuotaExceededError") throw e;
            await sleep();
          }
        }
      }
      if (gone()) return;
      begins = undefined;
      if (media.readyState === "open") media.endOfStream();
    } catch {
      if (!gone()) on.error();
    }
  };
  const seek = () => {
    // The place where a run begins already is not another one.
    if (begins !== undefined && Math.abs(video.currentTime - begins) < 0.05) return;
    if (ready() === undefined) void go(video.currentTime);
  };
  // Firefox can miss what arrives while it goes to a place whose data was
  // removed, and then waits for ever. Asking again wakes it.
  let stuck = 0;
  const watch = setInterval(() => {
    stuck = video.seeking && (ready() ?? 0) > video.currentTime + 0.5 ? stuck + 1 : 0;
    if (stuck < 3) return;
    stuck = 0;
    video.currentTime = video.currentTime;
  }, 200);
  const stop = () => {
    turn++;
    clearInterval(watch);
    video.removeEventListener("seeking", seek);
    URL.revokeObjectURL(url);
    tape.close();
  };
  media.addEventListener("sourceopen", () => {
    media.duration = tape.seconds;
    buffer = media.addSourceBuffer(tape.type);
    video.addEventListener("seeking", seek);
    void go(from);
  }, { once: true });
  // Without this the other kind of source never opens.
  video.disableRemotePlayback = true;
  if (from || goes)
    video.addEventListener("loadedmetadata", () => {
      video.currentTime = from;
      if (goes) void video.play().catch(() => {});
    }, { once: true });
  return { url, stop };
}
