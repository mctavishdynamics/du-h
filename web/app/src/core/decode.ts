// What a browser cannot read or decode, done by FFmpeg in a worker: it opens
// containers, gives packets as they are, and decodes pictures and sound.

import type { Frame, Lib, Packet, Stream } from "../../../av/libav.mjs";
import type { Bytes } from "./repack";

/** A wide enough picture for a window; more only costs time. */
const WIDEST = 1280;
/** What claims to be larger is a trap or beyond any browser. */
const PIXELS = 36e6;
export const RATE = 48_000;

export interface Picture {
  /** In seconds. */
  t: number;
  step: number;
  width: number;
  height: number;
  /** Three planes, 4:2:0, without gaps. */
  data: Uint8Array<ArrayBuffer>;
}
export interface Sound {
  t: number;
  /** Two channels in turn. */
  data: Uint8Array<ArrayBuffer>;
}
export interface Parcel {
  t: number;
  step: number;
  key: boolean;
  data: Uint8Array;
}

/** A number of 64 bits comes in two halves. FFmpeg's word for "not known"
 *  is the lowest of them. */
const whole = (low?: number, high?: number) => {
  if (low === undefined || (low === 0 && (high ?? 0) === -0x80000000)) return undefined;
  return (high ?? 0) * 2 ** 32 + (low >>> 0);
};

let count = 0;

/** One file, open once for each of its tracks. Only one call at a time may
 *  run in FFmpeg, so nobody may read from two of these at once. */
export class Reel {
  private name = "";
  private format = 0;
  private packet = 0;
  streams: Stream[] = [];
  /** Where the file begins and how long it is, in seconds. */
  first = 0;
  seconds = 0;

  private lib: Lib;

  private constructor(lib: Lib) {
    this.lib = lib;
  }

  static async open(lib: Lib, file: Bytes) {
    // The page says itself what went wrong.
    await lib.av_log_set_level(-8);
    const r = new Reel(lib);
    r.name = `file-${++count}`;
    const files = ((lib as { files?: Map<string, Bytes> }).files ??= new Map());
    files.set(r.name, file);
    lib.onblockread ??= async (name, at, length) => {
      try {
        const f = files.get(name)!;
        // Small reads are many, and each crosses to the worker.
        const to = Math.min(f.size, at + Math.max(length, 1 << 18));
        await lib.ff_block_reader_dev_send(name, at, at < to ? await f.read(at, to) : new Uint8Array(0));
      } catch (error) {
        await lib.ff_block_reader_dev_send(name, at, null, { error });
      }
    };
    await lib.mkblockreaderdev(r.name, file.size);
    try {
      [r.format, r.streams] = await lib.ff_init_demuxer_file(r.name);
      r.packet = await lib.av_packet_alloc();
      const f = r.format;
      r.first = (whole(await lib.AVFormatContext_start_time(f), await lib.AVFormatContext_start_timehi(f)) ?? 0) / 1e6;
      r.seconds = Math.max(0, whole(await lib.AVFormatContext_duration(f), await lib.AVFormatContext_durationhi(f)) ?? 0) / 1e6;
      return r;
    } catch (e) {
      await r.close();
      throw e;
    }
  }

  async close() {
    const { lib } = this;
    if (this.format) await lib.avformat_close_input_js(this.format);
    if (this.packet) await lib.av_packet_free_js(this.packet);
    this.format = this.packet = 0;
    await lib.unlink(this.name).catch(() => {});
    (lib as { files?: Map<string, Bytes> }).files?.delete(this.name);
  }

  /** The first track of a kind that has a decoder. */
  async track(kind: "video" | "audio") {
    const type = kind === "video" ? this.lib.AVMEDIA_TYPE_VIDEO : this.lib.AVMEDIA_TYPE_AUDIO;
    for (const s of this.streams) if (s.codec_type === type && (await this.lib.avcodec_find_decoder(s.codec_id))) return s;
  }

  codec(s: Stream) {
    return this.lib.avcodec_get_name(s.codec_id);
  }

  /** The packets of one track from the key picture before a place on. */
  private async *packets(s: Stream, at: number): AsyncGenerator<Packet[]> {
    const { lib } = this;
    for (const o of this.streams) await lib.AVStream_discard_s(o.ptr, o.index === s.index ? 0 : lib.AVDISCARD_ALL);
    const to = Math.floor((at * s.time_base_den) / s.time_base_num);
    const seek = (flags: number) => lib.av_seek_frame(this.format, s.index, to >>> 0, Math.floor(to / 2 ** 32), flags);
    // A track can begin a little after the place: then its first picture.
    if ((await seek(lib.AVSEEK_FLAG_BACKWARD)) < 0) await seek(0);
    for (;;) {
      const [r, all] = await lib.ff_read_frame_multi(this.format, this.packet, { limit: s.codec_type === lib.AVMEDIA_TYPE_AUDIO ? 1 << 13 : 1 << 16 });
      if (all[s.index]?.length) yield all[s.index];
      // A file that is cut off or damaged ends where it cannot be read.
      if (r && r !== -lib.EAGAIN) return;
    }
  }

  /** Packets that need no decoding here. Undefined when one of the first does
   *  not tell when it shows: then only a decoder finds their order. */
  async parcels(s: Stream, at: number): Promise<AsyncGenerator<Parcel> | undefined> {
    const from = this.packets(s, at);
    const { value } = await from.next();
    const unit = s.time_base_num / s.time_base_den;
    const time = (p: Packet) => whole(p.pts, p.ptshi);
    if (!value || value.some((p: Packet) => time(p) === undefined)) return void (await from.return(undefined));
    const step = await this.step(s);
    return (async function* () {
      try {
        let last = 0;
        for (let list: Packet[] | undefined = value; list; list = (await from.next()).value) {
          for (const p of list) {
            const t = (last = (time(p) ?? last / unit + step / unit) * unit);
            yield { t, step: p.duration ? p.duration * unit : step, key: !!((p.flags ?? 0) & 1), data: p.data };
          }
        }
      } finally {
        await from.return(undefined);
      }
    })();
  }

  about(s: Stream) {
    return this.lib.ff_copyout_codecpar(s.codecpar);
  }

  private async step(s: Stream) {
    const [n, d] = [await this.lib.AVCodecParameters_framerate_num(s.codecpar), await this.lib.AVCodecParameters_framerate_den(s.codecpar)];
    const step = n > 0 && d > 0 ? d / n : s.time_base_num / s.time_base_den;
    return step > 0.001 && step < 1 ? step : 1 / 25;
  }

  /** Decodes one track and passes it through filters. */
  private async *decoded(s: Stream, at: number, filter: (first: Frame) => { words: string; input: object; output: object }): AsyncGenerator<Frame[]> {
    const { lib } = this;
    const [, c, packet, frame] = await lib.ff_init_decoder(s.codec_id, { codecpar: s.codecpar, time_base: [s.time_base_num, s.time_base_den] });
    let graph: [number, number, number] | undefined;
    let form = "";
    const copyoutFrame = s.codec_type === lib.AVMEDIA_TYPE_VIDEO ? "video_packed" : "default";
    const from = this.packets(s, at);
    const unit = s.time_base_num / s.time_base_den;
    try {
      const step = (await this.step(s)) / unit;
      let start: number | undefined;
      let last: number | undefined;
      for (let fin = false; !fin; ) {
        const next = await from.next();
        fin = !!next.done;
        const list: Packet[] = next.value ?? [];
        for (const p of list) start ??= whole(p.pts, p.ptshi) ?? whole(p.dts, p.dtshi);
        const frames = await lib.ff_decode_multi(c, packet, frame, list, { fin, ignoreErrors: true });
        for (const f of frames) {
          // Some containers do not tell when a picture shows.
          const known = whole(f.pts, f.ptshi) ?? whole(f.best_effort_timestamp, f.best_effort_timestamphi);
          const t = Math.round(known !== undefined && (last === undefined || known > last) ? known : last === undefined ? start ?? 0 : last + (f.nb_samples ? 1 : step));
          last = t;
          [f.pts, f.ptshi] = [t | 0, Math.floor(t / 2 ** 32)];
        }
        // A recording can change its size or its channels on the way.
        while (frames.length || (fin && graph)) {
          const like = (f: Frame) => [f.format, f.width, f.height, f.sample_rate, f.channel_layout, f.sample_aspect_ratio].join();
          let n = 0;
          while (n < frames.length && like(frames[n]) === (n ? like(frames[0]) : form)) n++;
          if (!n && frames.length) {
            if (graph) {
              const rest = await lib.ff_filter_multi(graph[1], graph[2], frame, [], { fin: true, copyoutFrame });
              await lib.avfilter_graph_free_js(graph[0]);
              graph = undefined;
              if (rest.length) yield rest;
            }
            const { words, input, output } = filter(frames[0]);
            form = like(frames[0]);
            graph = await lib.ff_init_filter_graph(words, { time_base: [s.time_base_num, s.time_base_den], ...input }, output);
            continue;
          }
          const last = fin && n === frames.length;
          const out = await lib.ff_filter_multi(graph![1], graph![2], frame, frames.splice(0, n), { fin: last, copyoutFrame });
          if (out.length) yield out;
          if (last) break;
        }
      }
    } finally {
      await from.return(undefined);
      if (graph) await lib.avfilter_graph_free_js(graph[0]);
      await lib.ff_free_decoder(c, packet, frame);
    }
  }

  async *pictures(s: Stream, at: number): AsyncGenerator<Picture> {
    const { lib } = this;
    const step = await this.step(s);
    const { width = 0, height = 0 } = await this.about(s);
    if (width * height > PIXELS) throw new Error("too large");
    const all = this.decoded(s, at, (f) => {
      const [n, d] = f.sample_aspect_ratio ?? [1, 1];
      const pixel = n > 0 && d > 0 ? Math.min(10, Math.max(0.1, n / d)) : 1;
      const fit = Math.min(1, WIDEST / (f.width! * pixel));
      const even = (x: number) => Math.max(2, Math.round((x * fit) / 2) * 2);
      return {
        // Only pictures that say that they are interlaced are changed.
        words: `yadif=deint=interlaced,scale=${even(f.width! * pixel)}:${even(f.height!)}:flags=bilinear,setsar=1,format=yuv420p,settb=1/90000`,
        input: { type: lib.AVMEDIA_TYPE_VIDEO, pix_fmt: f.format, width: f.width, height: f.height },
        output: { type: lib.AVMEDIA_TYPE_VIDEO, pix_fmt: lib.AV_PIX_FMT_YUV420P },
      };
    });
    for await (const list of all)
      for (const f of list) yield { t: (whole(f.pts, f.ptshi) ?? 0) / 90_000, step, width: f.width!, height: f.height!, data: f.data as Uint8Array<ArrayBuffer> };
  }

  /** The sound from a place on. It begins there with silence when the file
   *  has none yet. */
  async *sounds(s: Stream, at: number): AsyncGenerator<Sound> {
    const { lib } = this;
    const all = this.decoded(s, at, (f) => ({
      words: `aresample=${RATE},aformat=sample_fmts=flt:sample_rates=${RATE}:channel_layouts=stereo`,
      input: { type: lib.AVMEDIA_TYPE_AUDIO, sample_rate: f.sample_rate, sample_fmt: f.format, channel_layout: f.channel_layout },
      output: { type: lib.AVMEDIA_TYPE_AUDIO, sample_rate: RATE, sample_fmt: lib.AV_SAMPLE_FMT_FLT, channel_layout: 3 },
    }));
    // The samples follow each other without a gap, as long as the file
    // does not leave one itself.
    let next: number | undefined;
    for await (const list of all) {
      const length = list.reduce((n, f) => n + f.nb_samples! * 2, 0);
      const data = new Float32Array(length);
      let to = 0;
      for (const f of list) {
        data.set((f.data as unknown as Float32Array).subarray(0, f.nb_samples! * 2), to);
        to += f.nb_samples! * 2;
      }
      const told = (whole(list[0].pts, list[0].ptshi) ?? 0) / RATE;
      if (next === undefined && told > at && told < at + 2) {
        yield { t: at, data: new Uint8Array(Math.round((told - at) * RATE) * 8) };
        next = told;
      }
      const t: number = next === undefined || Math.abs(told - next) > 0.1 ? told : next;
      next = t + length / 2 / RATE;
      if (next <= at) continue;
      const early = Math.max(0, Math.round((at - t) * RATE));
      if (early * 2 < length) yield { t: t + early / RATE, data: new Uint8Array(data.buffer, early * 8) };
    }
  }
}
