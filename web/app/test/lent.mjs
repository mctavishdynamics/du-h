// The server converts a video that the person lent it, and forgets it. The
// caller starts, restarts and looks at the converter.
//
//   node test/lent.mjs <page url> <work folder>

import { execFileSync } from "node:child_process";
import { join } from "node:path";
import { at, choose, files, gone, help, newVault, pick, press, row, see, shot, step, steps, until } from "./lib.mjs";

// Gray for 40 seconds, then red.
execFileSync("/usr/bin/ffmpeg", ["-loglevel", "error", "-y", "-f", "lavfi", "-i",
  "color=gray:size=1920x1080:rate=25:duration=40[a];color=red:size=1920x1080:rate=25:duration=30[b];[a][b]concat,noise=alls=4:allf=t",
  "-f", "lavfi", "-i", "sine=duration=70", "-t", "70", "-c:v", "libx264", "-preset", "ultrafast", "-crf", "34", "-pix_fmt", "yuv420p", "-g", "50", "-c:a", "aac", join(files, "film.mp4")]);
execFileSync("/usr/bin/ffmpeg", ["-loglevel", "error", "-y", "-ss", "35", "-i", join(files, "film.mp4"), "-t", "20", "-c:v", "mpeg4", "-c:a", "ac3", join(files, "old.avi")]);

execFileSync("/usr/bin/ffmpeg", ["-loglevel", "error", "-y", "-f", "lavfi", "-i", "anoisesrc=d=60:r=44100", "-ac", "2", join(files, "song.wav")]);

const SAYS = "Converted live by the server";
/** The keys of the qualities: which is pressed in, and which can be. */
const keys = (p) => p.$$eval(".quality button", (all) => all.map((b) => `${b.textContent}${b.disabled ? " off" : ""}${b.ariaPressed === "true" ? " on" : ""}`).join(", "));
const shows = (p, what) => until(what, async () => (await keys(p)) === what);
const lend = async (p, lines) => {
  await press(p, `${lines}p`);
  await see(p, "could copy its key");
};
const seen = async (p, places, wide, long) => {
  for (const [t, red] of places) {
    const s = await at(p, t);
    if (Math.abs(s.at - t) > 0.5 || s.red !== red || s.wide !== wide || Math.abs(s.long - long) > 0.5) throw new Error(`at ${t}: ${JSON.stringify(s)}`);
  }
};

await steps("lent", {}, async (p) => {
  await newVault(p);
  await choose(p, ["film.mp4", "old.avi", "song.wav"]);
  await row(p, "song.wav");
  await pick(p, "film.mp4");
  // The choice is there before anything plays.
  await shows(p, "Original on, 720p off, 360p off");
  await see(p, "Plays the original.");
  await shot(p, "player-before");
  await press(p, "Play");
  await see(p, "Original, ");
  await until("it plays by itself", () => p.$eval(".panel video", (v) => v.currentTime > 0.5 && !v.paused));
  await new Promise((r) => setTimeout(r, 1000));
  await shows(p, "Original on, 720p off, 360p off");
  await press(p, "Pause");
  await until("it stands", () => p.$eval(".panel video", (v) => v.paused));
  await press(p, "Mute");
  await until("no sound", () => p.$eval(".panel video", (v) => v.muted));
  await press(p, "Sound on");
  // The keys, once the picture was pressed.
  await (await p.$(".show.plays")).click();
  await until("it goes on", () => p.$eval(".panel video", (v) => !v.paused));
  await p.keyboard.press("Space");
  const was = await until("the pause", () => p.$eval(".panel video", (v) => v.paused && v.currentTime));
  await p.keyboard.press("ArrowRight");
  await until("5 seconds on", () => p.$eval(".panel video", (v, w) => v.currentTime > w + 4 && v.currentTime < w + 6, was));
  await pick(p, "old.avi");
  step("a server without a converter offers nothing");

  await help("start");
  await pick(p, "song.wav");
  await shows(p, "Original on, 128k");
  await press(p, "128k");
  await see(p, "could copy its key");
  await shot(p, "song-question");
  await press(p, "Play at 128k");
  await see(p, `${SAYS}, 128 kbit/s`);
  await until("the song sounds", () => p.$eval(".panel video", (v) => v.currentTime > 0.5 && !v.paused));
  await p.$eval(".panel video", (v) => (v.currentTime = 50));
  await until("the end of the song", () => p.$eval(".panel video", (v) => v.currentTime > 50.5 && Math.abs(v.duration - 60) < 0.5));
  await shows(p, "Original, 128k on");
  await shot(p, "song-from-the-server");
  await press(p, "Original");
  await see(p, "Original, ");
  await help("idle");
  step("the server sends a song at 128 kbit/s and forgets it");

  await pick(p, "film.mp4");
  await press(p, "Play");
  await shows(p, "Original on, 720p, 360p");
  await at(p, 50);
  await lend(p, 360);
  await shot(p, "lent-question");
  await press(p, "Cancel");
  await see(p, "Original, ");
  await help("idle");
  step("the question alone gives nothing");

  await lend(p, 360);
  await press(p, "Play in 360p");
  await see(p, `${SAYS}, 640 by 360`);
  await until("the place where the original was", () => p.$eval(".panel video", (v) => v.readyState > 1 && v.currentTime >= 50 && v.currentTime < 60));
  await shot(p, "lent");
  await seen(p, [[45, true], [5, false], [60, true], [20, false], [66, true]], 640, 70);
  const ended = await until("the end", () =>
    p.$eval(".panel video", async (v) => {
      v.muted = true;
      await v.play();
      return new Promise((r) => (v.addEventListener("ended", () => r(v.currentTime), { once: true }), setTimeout(() => r(null), 20000)));
    }));
  if (ended < 69) throw new Error(`it ended at ${ended}`);
  step("the server sent it smaller, from the same place, at five places and to the end");

  // The same permission covers the other size of this video.
  await press(p, "720p");
  await see(p, `${SAYS}, 1280 by 720`);
  await shows(p, "Original, 720p on, 360p");
  await until("the beginning of what was over", () => p.$eval(".panel video", (v) => v.videoWidth === 1280 && v.currentTime < 20));
  await seen(p, [[69.5, true]], 1280, 70);
  await at(p, 45);
  await press(p, "Original");
  await see(p, "Original, ");
  await until("the original at that place", () => p.$eval(".panel video", (v) => v.videoWidth === 1920 && v.currentTime >= 44 && v.currentTime < 60));
  await gone(p, SAYS);
  await help("idle");
  step("stopped, the server holds nothing and the original plays");

  // A file that this browser cannot decode itself, and a quality that is
  // chosen before it plays.
  await pick(p, "old.avi");
  await shows(p, "Original on, 720p, 360p");
  await lend(p, 720);
  await press(p, "Play in 720p");
  await see(p, `${SAYS}, 1280 by 720`);
  await seen(p, [[12, true], [2, false]], 1280, 20);
  await pick(p, "film.mp4");
  await help("idle");
  await pick(p, "old.avi");
  await press(p, "Play");
  await shows(p, "Original on, 720p, 360p");
  await gone(p, SAYS);
  step("the next look at a video asks again");

  await lend(p, 720);
  await press(p, "Play in 720p");
  await see(p, SAYS);
  await help("start");
  await see(p, "The server no longer sends this video");
  await shows(p, "Original on, 720p, 360p");
  step("a converter that started anew forgot the video, and the page says so");

  // The widths of two telephones: every key in one row, and inside the page.
  for (const width of [390, 360]) {
    await p.setViewport({ width, height: 780 });
    // An open file covers the list there.
    if (width === 390) await pick(p, "old.avi");
    await shows(p, "Original on, 720p, 360p");
    const row = await p.$$eval(".deck .keys button", (all) => all.map((b) => b.getBoundingClientRect()).map((r) => [Math.round(r.top + r.height / 2), Math.round(r.right)]));
    if (row.length !== 6 || new Set(row.map((r) => r[0])).size > 1 || row.some((r) => r[1] > width)) throw new Error(`the keys at ${width}: ${JSON.stringify(row)}`);
    await shot(p, `player-${width}`);
  }
  await p.setViewport({ width: 1280, height: 800 });
  await pick(p, "old.avi");
  step("all keys fit a telephone");

  await lend(p, 720);
  await press(p, "Play in 720p");
  await see(p, SAYS);
  await press(p, "Lock");
  await see(p, "Unlock");
  await help("idle");
  step("locked, the server holds nothing");
});
