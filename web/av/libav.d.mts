// The part of libav.js that the web app uses. Numbers are pointers.
export interface Packet {
  data: Uint8Array;
  pts?: number;
  ptshi?: number;
  dts?: number;
  dtshi?: number;
  flags?: number;
  duration?: number;
}
export interface Frame {
  data: Uint8Array;
  format: number;
  pts?: number;
  ptshi?: number;
  best_effort_timestamp?: number;
  best_effort_timestamphi?: number;
  channel_layout?: number;
  nb_samples?: number;
  sample_rate?: number;
  width?: number;
  height?: number;
  sample_aspect_ratio?: [number, number];
}
export interface Stream {
  ptr: number;
  index: number;
  codecpar: number;
  codec_type: number;
  codec_id: number;
  time_base_num: number;
  time_base_den: number;
  duration: number;
}
export interface Lib {
  onblockread?: (name: string, at: number, length: number) => void;
  mkblockreaderdev(name: string, size: number): Promise<void>;
  ff_block_reader_dev_send(name: string, at: number, data: Uint8Array | null, more?: { error?: unknown }): Promise<void>;
  av_log_set_level(level: number): Promise<void>;
  unlink(name: string): Promise<void>;
  ff_init_demuxer_file(name: string): Promise<[number, Stream[]]>;
  ff_read_frame_multi(format: number, packet: number, how: { limit: number }): Promise<[number, Record<number, Packet[]>]>;
  ff_init_decoder(codec: number, how: { codecpar: number; time_base: [number, number] }): Promise<[number, number, number, number]>;
  ff_decode_multi(c: number, packet: number, frame: number, packets: Packet[], how: { fin?: boolean; ignoreErrors?: boolean; copyoutFrame?: string }): Promise<Frame[]>;
  ff_decode_filter_multi(c: number, from: number, to: number, packet: number, frame: number, packets: Packet[], how: { fin?: boolean; ignoreErrors?: boolean; copyoutFrame?: string }): Promise<Frame[]>;
  ff_filter_multi(from: number, to: number, frame: number, frames: Frame[], how: { fin?: boolean; copyoutFrame?: string }): Promise<Frame[]>;
  ff_init_filter_graph(words: string, input: object, output: object): Promise<[number, number, number]>;
  ff_free_decoder(c: number, packet: number, frame: number): Promise<void>;
  ff_copyout_codecpar(par: number): Promise<{ extradata?: Uint8Array; width?: number; height?: number; format: number; channels?: number }>;
  av_packet_alloc(): Promise<number>;
  av_packet_free_js(p: number): Promise<void>;
  avfilter_graph_free_js(graph: number): Promise<void>;
  avformat_close_input_js(format: number): Promise<void>;
  av_seek_frame(format: number, stream: number, at: number, atHigh: number, flags: number): Promise<number>;
  avcodec_get_name(id: number): Promise<string>;
  avcodec_find_decoder(id: number): Promise<number>;
  AVFormatContext_duration(format: number): Promise<number>;
  AVFormatContext_durationhi(format: number): Promise<number>;
  AVFormatContext_start_time(format: number): Promise<number>;
  AVFormatContext_start_timehi(format: number): Promise<number>;
  AVStream_discard_s(stream: number, how: number): Promise<void>;
  AVCodecParameters_framerate_num(par: number): Promise<number>;
  AVCodecParameters_framerate_den(par: number): Promise<number>;
  AVMEDIA_TYPE_VIDEO: number;
  AVMEDIA_TYPE_AUDIO: number;
  AV_SAMPLE_FMT_FLT: number;
  AV_PIX_FMT_YUV420P: number;
  AVERROR_EOF: number;
  AVDISCARD_ALL: number;
  AVSEEK_FLAG_BACKWARD: number;
  EAGAIN: number;
  terminate(): void;
}
declare const libav: {
  LibAV(how: { noworker?: boolean; factory?: unknown; toImport?: string; wasmurl: string }): Promise<Lib>;
};
export default libav;
