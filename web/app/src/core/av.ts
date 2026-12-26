// Loads FFmpeg from its own files, and only when a video needs it.

import libav, { type Lib } from "../../../av/libav.mjs";
import core from "../../../av/libav-core.mjs?url";
import wasm from "../../../av/libav-core.wasm?url";

export const load = (): Promise<Lib> =>
  libav.LibAV({ toImport: new URL(core, location.href).href, wasmurl: new URL(wasm, location.href).href });
