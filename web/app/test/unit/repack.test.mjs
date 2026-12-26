// Videos in containers that browsers refuse, repacked and then read again
// by FFmpeg.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { open } from "../../src/core/repack.ts";

const dir = mkdtempSync(join(tmpdir(), "repack-"));
after(() => rmSync(dir, { recursive: true }));

const make = (name, ...how) => {
  const to = join(dir, name);
  execFileSync("/usr/bin/ffmpeg", ["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x180:rate=25:duration=20", "-f", "lavfi", "-i", "sine=duration=20", "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", "-g", "50", "-bf", "2", ...how, to]);
  return readFileSync(to);
};
const file = (bytes, read = []) => ({ size: bytes.length, read: async (a, b) => (read.push(b - a), new Uint8Array(bytes.subarray(a, b))) });
const packets = (bytes, of) => {
  const at = join(dir, "out.mp4");
  writeFileSync(at, bytes);
  const out = execFileSync("/usr/bin/ffprobe", ["-v", "error", "-select_streams", of, "-show_entries", "packet=pts_time,data_hash", "-show_data_hash", "md5", "-of", "json", at], { encoding: "utf8" });
  return JSON.parse(out).packets;
};
const all = async (run) => {
  const list = [];
  for await (const c of run) list.push(c);
  return Buffer.concat(list);
};

for (const [name, ...how] of [["a.mkv", "-c:a", "aac"], ["b.ts", "-c:a", "aac"], ["c.mkv", "-c:a", "libopus"], ["d.mov", "-c:a", "aac"]])
  test(`${name} with ${how[1]} plays from any place`, async () => {
    const bytes = file(make(name, ...how));
    const tape = await open(bytes, { supports: () => true });
    assert.ok(Math.abs(tape.seconds - 20) < 0.2, `${tape.seconds}`);
    assert.match(tape.type, how[1] === "aac" ? /^video\/mp4; codecs="avc1\.[0-9a-f]{6}, mp4a\.40\.2"$/i : /, opus"$/);
    assert.deepEqual([tape.pictures, tape.sound], ["same", "same"]);
    const whole = await all(tape.run(0));
    const seen = packets(whole, "v");
    assert.equal(seen.length, 500);
    assert.ok(Number(seen[0].pts_time) < 0.1, seen[0].pts_time);
    // The part from a later place has the same pictures at the same times.
    const late = await all(tape.run(11));
    const from = packets(late, "v");
    assert.ok(Math.abs(Number(from[0].pts_time) - 10) < 0.1, from[0].pts_time);
    assert.deepEqual(from.map((p) => p.data_hash), seen.slice(500 - from.length).map((p) => p.data_hash));
    const near = Number(packets(late, "a")[0].pts_time);
    assert.ok(near > 9.8 && near < 10.2, `${near}`);
    tape.close();
    // Without a decoder for the sound the pictures play alone.
    const mute = await open(bytes, { supports: (t) => !/mp4a|opus/.test(t) });
    assert.equal(mute.sound, "lost");
    assert.equal(packets(await all(mute.run(11)), "a").length, 0);
    mute.close();
  });

test("what is no video is refused, and a tape that stops reads no further", async () => {
  await assert.rejects(open(file(Buffer.alloc(5000, 7)), { supports: () => true }));
  const bytes = make("e.mkv", "-c:a", "aac", "-b:v", "8M", "-minrate", "8M", "-maxrate", "8M", "-bufsize", "8M", "-x264-params", "nal-hrd=cbr");
  const read = [];
  const tape = await open(file(bytes, read), { supports: () => true });
  for await (const _ of tape.run(0)) break;
  const n = read.reduce((a, b) => a + b, 0);
  assert.ok(n < bytes.length / 2, `${n} of ${bytes.length}`);
  tape.close();
});
