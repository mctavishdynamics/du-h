// Videos in containers that the browser refuses play from the vault with no
// other device: the page puts their pictures into another container.
//
//   node test/repack.mjs <page url> <work folder>

import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { choose, files, newVault, pick, press, row, see, shot, step, steps, until } from "./lib.mjs";

// Gray for 70 seconds, then red. Noise gives it some weight.
const film = (name, seconds, ...sound) =>
  execFileSync("/usr/bin/ffmpeg", ["-loglevel", "error", "-y", "-f", "lavfi", "-i",
    `color=gray:size=640x360:rate=25:duration=70[a];color=red:size=640x360:rate=25:duration=50[b];[a][b]concat,noise=alls=12:allf=t`,
    "-f", "lavfi", "-i", "sine=duration=120", "-t", String(seconds), "-c:v", "libx264", "-preset", "ultrafast", "-crf", "30", "-pix_fmt", "yuv420p", "-g", "100", ...sound, join(files, name)]);
film("trip.m2ts", 120, "-c:a", "aac");
film("tape.mts", 100, "-c:a", "ac3", "-f", "mpegts", "-mpegts_m2ts_mode", "1");

const other = (name, ...how) =>
  execFileSync("/usr/bin/ffmpeg", ["-loglevel", "fatal", "-y", "-i", join(files, "trip.m2ts"), "-t", "100", ...how, join(files, name)]);
other("old.avi", "-c:v", "mpeg4", "-b:v", "1500k", "-c:a", "ac3");
other("clip.wmv", "-c:v", "wmv2", "-b:v", "1500k", "-c:a", "wmav2");
other("web.flv", "-c:v", "copy", "-c:a", "libmp3lame", "-ar", "44100");
other("mixed.mkv", "-c:v", "copy", "-c:a", "ac3");
writeFileSync(join(files, "broken.avi"), "no video at all ".repeat(5000));

/** Goes to a place and tells what is seen there. */
const at = async (p, t) => {
  try {
    return await there(p, t);
  } catch (e) {
    const v = await p.evaluate(() => {
      const v = document.querySelector(".panel video");
      return v && { at: v.currentTime, ready: v.readyState, seeking: v.seeking, error: v.error?.message, has: [...Array(v.buffered.length)].map((_, i) => [v.buffered.start(i), v.buffered.end(i)]) };
    });
    throw new Error(`${e.message}: ${JSON.stringify(v)}`);
  }
};
const there = (p, t) =>
  until(`the picture at ${t}`, () =>
    p.evaluate(async (t) => {
      const v = document.querySelector(".panel video");
      if (!(v?.readyState > 1)) return null;
      const there = new Promise((r) => v.addEventListener("seeked", () => r(true), { once: true }));
      v.currentTime = t;
      if (!(await Promise.race([there, new Promise((r) => setTimeout(r, 10000))]))) return null;
      const c = Object.assign(document.createElement("canvas"), { width: 8, height: 8 }).getContext("2d");
      c.drawImage(v, 0, 0, 8, 8);
      const [r, g] = c.getImageData(4, 4, 1, 1).data;
      return { at: v.currentTime, long: v.duration, wide: v.videoWidth, red: r - g > 100 };
    }, t));

await steps("repack", {}, async (p) => {
  await newVault(p);
  await choose(p, ["trip.m2ts", "tape.mts", "old.avi", "clip.wmv", "web.flv", "mixed.mkv", "broken.avi"]);
  await row(p, "tape.mts");
  await pick(p, "trip.m2ts");
  await press(p, "Play");
  await see(p, "this page repacks it");
  for (const [t, red] of [[3, false], [100, true], [40, false], [75, true], [1, false]]) {
    const s = await at(p, t);
    if (Math.abs(s.at - t) > 0.5 || s.red !== red || s.wide !== 640 || Math.abs(s.long - 120) > 0.5) throw new Error(`at ${t}: ${JSON.stringify(s)}`);
  }
  await shot(p, "repack");
  step("a camera recording played from its vault at five places, with no copy and no other device");

  await at(p, 60);
  const ended = await until("the end", () =>
    p.evaluate(async () => {
      const v = document.querySelector(".panel video");
      v.muted = true;
      v.playbackRate = 8;
      await v.play();
      return new Promise((r) => {
        v.addEventListener("ended", () => r(v.currentTime), { once: true });
        setTimeout(() => r(null), 25000);
      });
    }));
  if (ended < 119) throw new Error(`it ended at ${ended}`);
  await press(p, "Stop");
  step("it played on over what was ready, to its end");

  // The page converts what has no decoder here, and only that.
  for (const [name, words] of [["tape.mts", "cannot decode its sound, so this page converts it"], ["old.avi", "converts it while it plays"], ["clip.wmv", "converts it while it plays"], ["web.flv", "repacks it and converts its sound"], ["mixed.mkv", "converts it"]]) {
    await pick(p, name);
    await press(p, "Play");
    if (name === "mixed.mkv") await p.waitForFunction(() => document.querySelector(".panel video")?.readyState > 1).then(() => p.$eval(".panel video", (v) => ((v.muted = true), v.play())));
    await see(p, words);
    for (const [t, red] of [[2, false], [90, true], [30, false]]) {
      const s = await at(p, t);
      if (Math.abs(s.at - t) > 0.5 || s.red !== red || Math.abs(s.long - 100) > 0.6) throw new Error(`${name} at ${t}: ${JSON.stringify(s)}`);
    }
    // It goes on by itself, with a sound that is no silence.
    const heard = await p.$eval(".panel video", async (v) => {
      v.muted = false;
      const c = new AudioContext();
      const [from, ear] = [c.createMediaElementSource(v), c.createAnalyser()];
      from.connect(ear);
      const [was, block] = [v.currentTime, new Float32Array(ear.fftSize)];
      await v.play();
      let most = 0;
      for (let i = 0; i < 60 && !(most > 0.02 && v.currentTime > was + 1.5); i++) {
        await new Promise((r) => setTimeout(r, 100));
        ear.getFloatTimeDomainData(block);
        most = Math.max(most, ...block);
      }
      v.pause();
      return { on: v.currentTime - was, most, state: c.state };
    });
    if (heard.on < 1.5 || heard.most < 0.02) throw new Error(`${name}: ${JSON.stringify(heard)}`);
    await shot(p, `repack-${name}`);
    await press(p, "Stop");
    step(`${name} played with its sound at three places`);
  }

  await pick(p, "broken.avi");
  await press(p, "Play");
  await see(p, "cannot decode this format");
  step("a file that is no video says so");
});
