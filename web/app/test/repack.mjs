// Videos in containers that the browser refuses play from the vault with no
// other device: the page puts their pictures into another container.
//
//   node test/repack.mjs <page url> <work folder>

import { execFileSync } from "node:child_process";
import { join } from "node:path";
import { choose, files, newVault, pick, press, row, see, shot, step, steps, until } from "./lib.mjs";

// Gray for 70 seconds, then red. Noise gives it some weight.
const film = (name, seconds, ...sound) =>
  execFileSync("/usr/bin/ffmpeg", ["-loglevel", "error", "-y", "-f", "lavfi", "-i",
    `color=gray:size=640x360:rate=25:duration=70[a];color=red:size=640x360:rate=25:duration=50[b];[a][b]concat,noise=alls=12:allf=t`,
    "-f", "lavfi", "-i", "sine=duration=120", "-t", String(seconds), "-c:v", "libx264", "-preset", "ultrafast", "-crf", "30", "-pix_fmt", "yuv420p", "-g", "100", ...sound, join(files, name)]);
film("trip.m2ts", 120, "-c:a", "aac");
film("tape.mts", 20, "-c:a", "ac3", "-f", "mpegts", "-mpegts_m2ts_mode", "1");

/** Goes to a place and tells what is seen there. */
const at = (p, t) =>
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
  await choose(p, ["trip.m2ts", "tape.mts"]);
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

  await pick(p, "tape.mts");
  await press(p, "Play");
  await see(p, "plays without");
  const s = await at(p, 15);
  if (s.red || Math.abs(s.at - 15) > 0.5) throw new Error(JSON.stringify(s));
  step("a recording whose sound has no decoder here showed its pictures and said so");
});
