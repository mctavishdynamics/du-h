// A video whose container the browser refuses, taken apart and put into one
// that it plays while it plays. The pictures and the sound stay as they are.
// Everything happens in this page, on parts that were verified before.

import {
  ALL_FORMATS, AppendOnlyStreamTarget, CustomSource, EncodedAudioPacketSource, EncodedPacketSink,
  EncodedVideoPacketSource, Input, Mp4OutputFormat, Output, type EncodedPacket,
} from "mediabunny";

/** A file that is read in ranges. */
export interface Bytes {
  size: number;
  read(from: number, to: number): Promise<Uint8Array>;
}

export interface Tape {
  seconds: number;
  /** What a media source has to support for the pictures, and with the sound. */
  pictures: string;
  whole?: string;
  /** The pieces of an MP4 from the key picture before a place on. */
  run(at: number, sound: boolean): AsyncGenerator<Uint8Array<ArrayBuffer>>;
  close(): void;
}

const join = (list: Uint8Array[]) => {
  const all = new Uint8Array(list.reduce((n, c) => n + c.length, 0));
  let at = 0;
  for (const c of list) all.set(c, at), (at += c.length);
  return all;
};

export async function open(file: Bytes): Promise<Tape> {
  const input = new Input({
    formats: ALL_FORMATS,
    source: new CustomSource({ getSize: () => file.size, read: (from, to) => file.read(from, to) }),
  });
  try {
    const video = await input.getPrimaryVideoTrack();
    const audio = await input.getPrimaryAudioTrack();
    const codec = await video?.getCodec();
    const words = await video?.getCodecParameterString();
    if (!video || !codec || !words) throw new Error("no pictures of a known form");
    const kind = await audio?.getCodec();
    const spoken = kind && (await audio!.getCodecParameterString());
    const tracks = audio && spoken ? [video, audio] : [video];
    // Some files begin later than at zero, and a player would wait there.
    const first = await input.getFirstTimestamp(tracks);
    const end = (await input.getDurationFromMetadata(tracks)) ?? (await input.computeDuration(tracks));
    const type = (...c: string[]) => `video/mp4; codecs="${c.join(", ")}"`;

    async function* run(at: number, sound: boolean) {
      const pictures = new EncodedPacketSink(video!);
      const start = (await pictures.getKeyPacket(at + first)) ?? (await pictures.getFirstKeyPacket());
      if (!start) throw new Error("no key picture");
      let made: Uint8Array[] = [];
      const output = new Output({
        format: new Mp4OutputFormat({ fastStart: "fragmented", minimumFragmentDuration: 0.5 }),
        target: new AppendOnlyStreamTarget(new WritableStream({ write: (c) => void made.push(c.slice()) })),
      });
      const lanes: { next?: EncodedPacket; from: AsyncGenerator<EncodedPacket>; add(p: EncodedPacket): Promise<void>; close(): void }[] = [];
      const lane = async (from: AsyncGenerator<EncodedPacket>, to: { add(p: EncodedPacket, meta?: object): Promise<void>; close(): void }, decoderConfig: object | null) => {
        let meta: object | undefined = decoderConfig ? { decoderConfig } : undefined;
        lanes.push({
          from, next: (await from.next()).value ?? undefined, close: () => to.close(),
          async add(p) {
            await to.add(p.clone({ timestamp: Math.max(0, p.timestamp - first) }), meta);
            meta = undefined;
          },
        });
      };
      try {
        const to = new EncodedVideoPacketSource(codec!);
        output.addVideoTrack(to, { rotation: await video!.getRotation() });
        await lane(pictures.packets(start), to, await video!.getDecoderConfig());
        if (sound && audio && kind) {
          const heard = new EncodedPacketSink(audio);
          const from = (await heard.getPacket(start.timestamp)) ?? (await heard.getFirstPacket());
          if (from) {
            const to = new EncodedAudioPacketSource(kind);
            output.addAudioTrack(to);
            await lane(heard.packets(from), to, await audio.getDecoderConfig());
          }
        }
        await output.start();
        for (;;) {
          const live = lanes.filter((l) => l.next);
          if (!live.length) break;
          const l = live.reduce((a, b) => (b.next!.timestamp < a.next!.timestamp ? b : a));
          await l.add(l.next!);
          l.next = (await l.from.next()).value ?? undefined;
          if (!l.next) l.close();
          if (made.length) {
            const out = join(made);
            made = [];
            yield out;
          }
        }
        await output.finalize();
        if (made.length) yield join(made);
      } finally {
        await Promise.allSettled(lanes.map((l) => l.from.return(undefined)));
        if (output.state === "pending" || output.state === "started") await output.cancel();
      }
    }
    return { seconds: end - first, pictures: type(words), whole: spoken ? type(words, spoken) : undefined, run, close: () => input.dispose() };
  } catch (e) {
    input.dispose();
    throw e;
  }
}

/** Seconds that are kept ready ahead, and behind. */
const AHEAD = 30;
const BEHIND = 20;

type Sources = { ManagedMediaSource?: typeof MediaSource; MediaSource?: typeof MediaSource };

/** Plays a tape in a media element. Throws when this browser has no decoder
 *  for its pictures. */
export async function play(file: Bytes, video: HTMLVideoElement, onError: () => void) {
  // An iPhone has only the first.
  const { ManagedMediaSource, MediaSource } = globalThis as Sources;
  const Source = MediaSource ?? ManagedMediaSource;
  if (!Source) throw new Error("no media source");
  const tape = await open(file);
  const sound = !!tape.whole && Source.isTypeSupported(tape.whole);
  const type = sound ? tape.whole! : tape.pictures;
  if (!Source.isTypeSupported(type)) {
    tape.close();
    throw new Error("no decoder");
  }
  const media = new Source();
  const url = URL.createObjectURL(media);
  let turn = 0;
  let buffer: SourceBuffer;
  const sleep = () => new Promise((r) => setTimeout(r, 100));
  const done = async (work: () => void) => {
    while (buffer.updating) await sleep();
    work();
    while (buffer.updating) await sleep();
  };
  /** The end of what is ready at the place where the video is. */
  const ready = () => {
    const { buffered, currentTime: at } = video;
    for (let i = 0; i < buffered.length; i++) if (buffered.start(i) <= at + 0.3 && at < buffered.end(i)) return buffered.end(i);
  };
  const go = async (at: number) => {
    const mine = ++turn;
    const gone = () => mine !== turn;
    try {
      // Only one stretch is ready at a time, so what follows it is never
      // missing.
      while (buffer.updating) await sleep();
      if (gone()) return;
      if (media.readyState === "open") buffer.abort();
      await done(() => buffer.remove(0, Infinity));
      for await (const piece of tape.run(at, sound)) {
        while (!gone() && (ready() ?? 0) - video.currentTime > AHEAD) await sleep();
        for (;;) {
          if (gone()) return;
          const old = video.currentTime - BEHIND;
          if (video.buffered.length && video.buffered.start(0) < old - BEHIND) await done(() => buffer.remove(0, old));
          if (gone()) return;
          try {
            await done(() => buffer.appendBuffer(piece));
            break;
          } catch (e) {
            // A long wait makes room.
            if ((e as Error).name !== "QuotaExceededError") throw e;
            await sleep();
          }
        }
      }
      if (!gone() && media.readyState === "open") media.endOfStream();
    } catch {
      if (!gone()) onError();
    }
  };
  const seek = () => {
    if (ready() === undefined) void go(video.currentTime);
  };
  const stop = () => {
    turn++;
    video.removeEventListener("seeking", seek);
    URL.revokeObjectURL(url);
    tape.close();
  };
  media.addEventListener("sourceopen", () => {
    media.duration = tape.seconds;
    buffer = media.addSourceBuffer(type);
    video.addEventListener("seeking", seek);
    void go(0);
  }, { once: true });
  // Without this the other kind of source never opens.
  video.disableRemotePlayback = true;
  return { url, sound: sound || !tape.whole ? "" : "This browser has no decoder for its sound, so it plays without. ", stop };
}
