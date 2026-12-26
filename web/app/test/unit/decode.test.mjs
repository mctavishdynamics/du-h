// FFmpeg as the page has it, on files that browsers do not know.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import factory from "../../../av/libav-core.mjs";
import libav from "../../../av/libav.mjs";
import { Reel } from "../../src/core/decode.ts";

const dir = mkdtempSync(join(tmpdir(), "decode-"));
const lib = await libav.LibAV({ noworker: true, factory, wasmurl: new URL("../../../av/libav-core.wasm", import.meta.url).href });
after(() => rmSync(dir, { recursive: true }));

/** Dark for 5 seconds, then bright; a tone only in the bright part. */
const make = (name, ...how) => {
  const to = join(dir, name);
  execFileSync("/usr/bin/ffmpeg", ["-loglevel", "fatal", "-y", "-f", "lavfi", "-i", "color=black:size=720x480:rate=25:duration=5[a];color=white:size=720x480:rate=25:duration=5[b];[a][b]concat",
    "-f", "lavfi", "-i", "sine=frequency=440:duration=10,volume=volume='4*gte(t,5)':eval=frame", "-g", "25", ...how, to]);
  const bytes = readFileSync(to);
  return { size: bytes.length, read: async (a, b) => new Uint8Array(bytes.subarray(a, b)) };
};
const list = async (from) => {
  const all = [];
  for await (const x of from) all.push(x);
  return all;
};
const floats = (s) => new Float32Array(s.data.buffer, s.data.byteOffset);
const near = (a, b, by, what) => assert.ok(Math.abs(a - b) <= by, `${what}: ${a} is not ${b}`);

for (const [name, codec, sound, ...how] of [
  ["a.avi", "mpeg4", "ac3", "-c:v", "mpeg4", "-bf", "2", "-c:a", "ac3"],
  ["b.wmv", "wmv2", "wmav2", "-c:v", "wmv2", "-c:a", "wmav2"],
  ["c.mpg", "mpeg2video", "mp2", "-c:v", "mpeg2video", "-aspect", "16:9", "-c:a", "mp2"],
  ["d.avi", "h264", "mp3", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "libmp3lame"],
  ["e.mkv", "hevc", "dts", "-c:v", "libx265", "-x265-params", "log-level=none", "-pix_fmt", "yuv420p10le", "-c:a", "dca", "-strict", "-2"],
  ["f.mov", "prores", "pcm_s16le", "-c:v", "prores_ks", "-c:a", "pcm_s16le"],
  ["g.flv", "flv1", "mp3", "-c:v", "flv", "-c:a", "libmp3lame", "-ar", "44100"],
])
  test(`${name}: ${codec} and ${sound}`, async () => {
    const r = await Reel.open(lib, make(name, ...how));
    near(r.seconds, 10, 0.3, "the length");
    const v = await r.track("video");
    const a = await r.track("audio");
    assert.equal(await r.codec(v), codec);
    assert.equal(await r.codec(a), sound);

    const all = await list(r.pictures(v, r.first));
    near(all.length, 250, 3, "the number of pictures");
    const [wide, high] = codec === "mpeg2video" ? [854, 480] : [720, 480];
    for (const p of all) {
      assert.deepEqual([p.width, p.height, p.data.length], [wide, high, (wide * high * 3) / 2]);
      const t = p.t - r.first;
      if (Math.abs(t - 5) > 0.1) assert.equal(p.data[1000] > 128, t > 5, `the picture at ${t}`);
    }
    all.slice(1).forEach((p, i) => near(p.t - all[i].t, 0.04, 0.021, "the step"));

    // From a later place on, and the sound too.
    const late = await list(r.pictures(v, r.first + 7));
    near(late[0].t - r.first, 7, 1.2, "the later place");
    assert.ok(late[0].data[1000] > 128);
    const loud = await list(r.sounds(a, r.first));
    const at = loud.find((s) => floats(s).some((x) => Math.abs(x) > 0.1));
    const i = floats(at).findIndex((x) => Math.abs(x) > 0.1);
    near(at.t + i / 2 / 48000 - r.first, 5, 0.12, "the beginning of the tone");
    near(loud.at(-1).t + loud.at(-1).data.length / 8 / 48000 - r.first, 10, 0.2, "the end of the sound");
    const second = await list(r.sounds(a, r.first + 8));
    near(second[0].t - r.first, 8, 0.001, "the sound of the later place");
    await r.close();
  });

test("packets keep their order, or a decoder is asked for", async () => {
  const flv = await Reel.open(lib, make("h.flv", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-bf", "2", "-an"));
  const v = await flv.track("video");
  const some = await list(await flv.parcels(v, 4));
  assert.ok(some[0].key && some[0].t <= 4.1 && some[0].t > 2.9, `${some[0].t}`);
  assert.equal((await flv.about(v)).extradata[0], 1);
  await flv.close();
  await assert.rejects(Reel.open(lib, { size: 9000, read: async (a, b) => new Uint8Array(b - a).fill(9) }));
  await assert.rejects(Reel.open(lib, { size: 9000, read: async () => { throw new Error("the line is down"); } }));
});

test("a recording that changes its size and its channels on the way", async () => {
  const part = (name, size, channels) => {
    make(name, "-t", "2", "-vf", `scale=${size}`, "-c:v", "mpeg2video", "-c:a", "ac3", "-ac", channels);
    return readFileSync(join(dir, name));
  };
  const bytes = Buffer.concat([part("i.ts", "720:480", "2"), part("j.ts", "352:288", "6")]);
  const r = await Reel.open(lib, { size: bytes.length, read: async (a, b) => new Uint8Array(bytes.subarray(a, b)) });
  // In square pixels.
  const all = await list(r.pictures(await r.track("video"), r.first));
  assert.deepEqual([...new Set(all.map((p) => `${p.width}x${p.height}`))], ["720x480", "384x288"]);
  assert.ok(all.length > 95, `${all.length}`);
  assert.ok(all.every((p) => p.data.length === (p.width * p.height * 3) / 2));
  const sound = await list(r.sounds(await r.track("audio"), r.first));
  assert.ok(sound.reduce((n, x) => n + x.data.length / 8 / 48000, 0) > 3.8);
  await r.close();
});
