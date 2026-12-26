// Drives the browser client in Firefox as a person does.
//
//   node test/e2e.mjs <service url> <work folder>
//
// SHOTS=<folder> also saves screenshots of the surfaces.

import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { agree, browser, button, call, choice, choose, downloads, field, files, go, gone, home, menu, offered, pattern, pick, press, problems, row, see, shot, shots, signIn, sleep, step, until, url, work } from "./lib.mjs";

const big = pattern(20 * 1024 * 1024 + 777, "E2E-PLAINTEXT");
writeFileSync(join(files, "big.bin"), big);
writeFileSync(join(files, "report.txt"), "E2E-PLAINTEXT first report\n");
const ff = (...a) => execFileSync("/usr/bin/ffmpeg", ["-loglevel", "error", "-y", ...a]);
ff("-f", "lavfi", "-i", "testsrc=size=1400x900:rate=1", "-frames:v", "1", join(files, "photo.png"));
ff("-f", "lavfi", "-i", "testsrc=size=480x270:rate=24", "-t", "6", "-c:v", "libvpx", "-b:v", "900k", join(files, "clip.webm"));

// Firefox cannot decode this one, so only the streaming copy plays.
ff("-f", "lavfi", "-i", "testsrc=size=1920x1080:rate=24", "-t", "20", "-vf", "noise=alls=40:allf=t+u", "-c:v", "mpeg4", "-b:v", "8M", join(files, "tour.mkv"));

const PASS = "correct horse battery";
const one = await browser("one");
let two;
let phone;
try {
  const { p } = one;
  await signIn(p);
  await see(p, "Set up this browser");
  await shot(p, "01-setup");
  await field(p, "Name of this device", "First browser");
  // Without a vault, creating is the suggestion, and joining says why not.
  const suggested = (x) => x.$eval(".btn.primary", (e) => e.textContent.trim());
  if ((await suggested(p)) !== "Create a new vault") throw new Error("the wrong choice is suggested");
  await press(p, "Join an existing vault");
  await press(p, "Show the code");
  await see(p, "This account has no vault yet; create one first");
  await press(p, "Back");
  await press(p, "Create a new vault");
  await see(p, "What this server sees");
  // Without consent there is no way on.
  const stuck = await p.$$eval("button", (l) => l.find((b) => b.textContent.trim() === "Continue").disabled);
  if (!stuck) throw new Error("a vault could be made without the consent of the owner");
  await agree(p);
  await shot(p, "02-operator");
  await press(p, "Continue");
  await field(p, "Unlock passphrase", PASS);
  await field(p, "Repeat it", PASS);
  await press(p, "Create the vault");
  await see(p, "Save the recovery kit");
  // The page closes before the kit is saved: the kit is not lost.
  await p.goto(url);
  await field(p, "Unlock passphrase", PASS);
  await press(p, "Unlock");
  await see(p, "Save the recovery kit");
  await press(p, "Later");
  await go(p, "Recovery kit not tested");
  await see(p, "No recovery kit is saved");
  await button(p, "Save the kit");
  await shot(p, "02-kit-later");
  await p.goto(url);
  await field(p, "Unlock passphrase", PASS);
  await press(p, "Unlock");
  await see(p, "Save the recovery kit");
  const kitFile = () => until("the kit file", () => readdirSync(downloads).find((f) => f.includes("recovery-kit") && !f.endsWith(".part") && !existsSync(join(downloads, `${f}.part`))));
  // One copy with a passphrase, for later, and one without.
  const box = await p.waitForSelector('.check input');
  await box.click();
  await field(p, "Kit passphrase", "kit words apart");
  await press(p, "Save the kit");
  const locked = join(work, "protected-kit.txt");
  const first = await kitFile();
  await button(p, "Save it again");
  renameSync(join(downloads, first), locked);
  await box.click();
  await press(p, "Save it again");
  const kit = await kitFile();
  await see(p, "in the downloads of this browser");
  await shot(p, "03-kit");
  await press(p, "Continue");
  await see(p, "Test the kit");
  // Another file is refused, and the kit is chosen after that.
  await (await p.waitForSelector('input[type="file"]')).uploadFile(join(files, "report.txt"));
  await until("the refusal of another file", () => p.$('.card [role="alert"]'));
  await (await p.waitForSelector('input[type="file"]')).uploadFile(join(downloads, kit));
  await see(p, "This folder is empty");
  await see(p, "The kit opens this vault. Storage was not read independently yet.");
  // The browser no longer has the kit after its test.
  const kept = await p.evaluate(() => new Promise((done) => {
    const r = indexedDB.open("drive", 1);
    r.onsuccess = () => (r.result.transaction("device").objectStore("device").get("current").onsuccess = (e) => (r.result.close(), done(!!e.target.result.kit)));
  }));
  if (kept) throw new Error("the browser kept the tested kit");
  if ((await p.title()) !== "Files - Drive") throw new Error("the title of the page");
  await shot(p, "04-empty");
  step("signed in with PKCE, created a vault and tested the kit");

  await press(p, "New folder");
  await call(p, "Holiday");
  await pick(p, "Folder Holiday");
  await see(p, "This folder is empty");
  await choose(p, ["big.bin", "report.txt", "photo.png", "clip.webm"]);
  for (const n of ["big.bin", "report.txt", "photo.png", "clip.webm"]) await row(p, n);
  await until("a thumbnail in the list", () => p.$('.tile .pic img'));
  await see(p, "20.0 MiB");
  await shot(p, "05-list");
  step("uploaded four files; the browser made the preview of the photo");

  // The panel, a whole read back, and a verified download.
  await pick(p, "photo.png");
  await until("the large preview", () => p.$('.show img'));
  await shot(p, "06-panel");
  await pick(p, "big.bin");
  await press(p, "Verify now");
  await see(p, "matches the digest of its source");
  await press(p, "Download");
  const got = join(downloads, "big.bin");
  await until("the download", () => existsSync(got) && !existsSync(`${got}.part`) && readFileSync(got).length === big.length, 40000);
  if (!readFileSync(got).equals(big)) throw new Error("the download differs from the source");
  step("verified and downloaded 20 MiB; the bytes are equal");

  // Playback from the vault with a seek.
  await pick(p, "clip.webm");
  await press(p, "Play");
  const played = await until("the video", () =>
    p.evaluate(async () => {
      const v = document.querySelector("video");
      if (!v || !(v.duration > 5)) return null;
      v.currentTime = 4;
      await new Promise((r) => v.addEventListener("seeked", r, { once: true }));
      return { at: v.currentTime, w: v.videoWidth };
    }),
  );
  if (played.w !== 480 || Math.abs(played.at - 4) > 0.5) throw new Error(`playback: ${JSON.stringify(played)}`);
  await shot(p, "07-player");
  await press(p, "Stop");
  step("played and sought a video from verified segments");

  // A collision asks, and a new version keeps the old one.
  writeFileSync(join(files, "report.txt"), "E2E-PLAINTEXT second report, longer\n");
  await choose(p, ["report.txt"]);
  await see(p, "This name is taken");
  await shot(p, "08-collision");
  await press(p, "Add as new version");
  await gone(p, "This name is taken");
  await until("the new version", async () => /36 B/.test(await (await row(p, "report.txt")).evaluate((e) => e.getAttribute("aria-label"))));
  await pick(p, "report.txt");
  await press(p, "Version history");
  await see(p, "Make current");
  await shot(p, "09-versions");
  await press(p, "Make current");
  await see(p, "is current again");
  await press(p, "Close");
  step("resolved a collision with a new version and restored the first");

  // Back and Forward stay in the vault, and never lock it.
  await go(p, "Trash");
  await see(p, "The trash is empty");
  await go(p, "Settings");
  await see(p, "The recovery kit is tested");
  await p.evaluate(() => history.go(-2));
  await row(p, "report.txt");
  await p.evaluate(() => history.forward());
  await see(p, "The trash is empty");
  await p.evaluate(() => history.back());
  await row(p, "report.txt");
  if (/Holiday|report/.test(await p.evaluate(() => location.href + document.title))) throw new Error("a name is in the address");

  // The second mouse button opens the actions where the pointer is.
  await pick(p, "report.txt", { button: "right" });
  await until("the menu at the pointer", () => offered(p, "Move to trash"));
  await shot(p, "09-context");
  await p.keyboard.press("Escape");
  await until("the closed menu", async () => !(await offered(p, "Move to trash")));

  // Keyboard: rename with F2, trash with Delete, undo.
  await pick(p, "report.txt");
  await p.focus('.content [role="listbox"]');
  await p.keyboard.press("F2");
  await call(p, "Bericht.txt");
  await row(p, " Bericht.txt,");
  await pick(p, "Bericht.txt");
  await p.focus('.content [role="listbox"]');
  await p.keyboard.press("Delete");
  await see(p, "is in the trash");
  // The new name has an Undo of its own.
  await (await p.waitForSelector('::-p-xpath(//div[contains(@class, "toast ") or @class="toast"][contains(., "is in the trash")]//button[normalize-space()="Undo"])', { visible: true })).click();
  await row(p, "Bericht.txt");
  await p.type('input[type="search"]', "BERICHT");
  await see(p, "1 match on this device");
  await row(p, "Bericht.txt");
  await press(p, "Clear search");
  await press(p, "Show as list");
  await until("rows above", () => p.$(".spread .item"));
  await shot(p, "10-list");
  await press(p, "Show as grid");
  await until("tiles", () => p.$(".tile img"));
  step("renamed, trashed, undid and searched with the keyboard");

  // An upload that a reload interrupts, resumed with the same file.
  writeFileSync(join(files, "slow.bin"), pattern(40 * 1024 * 1024, "E2E-PLAINTEXT"));
  await go(p, "Transfers");
  await p.select("select", "5242880");
  await home(p);
  await pick(p, "Folder Holiday");
  await choose(p, ["slow.bin"]);
  await go(p, "Transfers");
  await until("confirmed segments", () =>
    p.evaluate(() => {
      const x = document.querySelector('.job [role="progressbar"]');
      const n = Number(x?.getAttribute("aria-valuenow"));
      return n >= 15 && n < 95;
    }),
  );
  await see(p, "In progress");
  if ((await p.$$(".job.ended .progress")).length) throw new Error("a finished transfer shows a progress bar");
  await shot(p, "11-transfers");
  await p.goto(url);
  await see(p, "Unlock passphrase for First browser");
  await shot(p, "12-unlock");
  await field(p, "Unlock passphrase", "not the passphrase");
  await press(p, "Unlock");
  await see(p, "The passphrase does not open this device.");
  await field(p, "Unlock passphrase", PASS);
  await press(p, "Unlock");
  await see(p, "1 to resume");
  await go(p, "Transfers");
  await see(p, "Interrupted when this page closed");
  const again = await p.waitForSelector('.line input[type="file"]');
  await again.uploadFile(join(files, "slow.bin"));
  await see(p, "Complete");
  step("resumed an upload after a reload; a wrong passphrase was refused");

  // A second browser joins with the code that it shows.
  two = await browser("two", { "ui.systemUsesDarkTheme": 1 });
  const q = two.p;
  await signIn(q);
  await field(q, "Name of this device", "Second browser");
  await press(q, "Join an existing vault");
  await shot(q, "12-join-how");
  await press(q, "Show the code");
  const code = await (await q.waitForSelector(".code")).evaluate((e) => e.textContent.trim());
  await q.evaluate(async () => void (await document.fonts.ready));
  await shot(q, "13-join");
  // The button copies exactly the code that the page shows.
  await q.evaluate(() => {
    const real = navigator.clipboard.writeText.bind(navigator.clipboard);
    navigator.clipboard.writeText = async (t) => { await real(t); window.copiedText = t; };
  });
  await press(q, "Copy the code");
  await see(q, "Copied");
  if ((await q.evaluate(() => window.copiedText)) !== code) throw new Error("another text was copied");
  await go(p, "Devices");
  await press(p, "Enter its code");
  await field(p, "Code on the new device", "ZZZZZ ZZZZZ ZZZZZ ZZZZZ");
  await field(p, "Name for the device", "Second browser");
  await press(p, "Approve");
  await until("the refusal of a wrong code", () => p.$('.dialog [role="alert"]'));
  await field(p, "Code on the new device", code);
  await shot(p, "14-approve");
  await press(p, "Approve");
  await see(p, "Second browser has full access now.");
  await see(q, "Protect this device");
  await field(q, "Unlock passphrase", PASS);
  await field(q, "Repeat it", PASS);
  await press(q, "Open the vault");
  await pick(q, "Folder Holiday");
  await until("the preview on the second browser", () => q.$('.tile .pic img'));
  for (const v of ["Trash", "Devices", "Settings"]) {
    await go(q, v);
    await sleep(300);
    await shot(q, `15-${v.toLowerCase()}`);
  }
  // The new passphrase is typed twice.
  await go(p, "Settings");
  await press(p, "Change the passphrase");
  await field(p, "Present passphrase", "not the present one");
  await field(p, "New passphrase", "another good passphrase");
  await field(p, "Repeat it", "another good passphrasf");
  await press(p, "Change it");
  await see(p, "The two entries differ.");
  await field(p, "Repeat it", "another good passphrase");
  await press(p, "Change it");
  await see(p, "This is not the present passphrase.");
  await shot(p, "22-passphrase");
  await press(p, "Cancel");
  // The owner names the vault; the second browser reads the name.
  await go(p, "Settings");
  await field(p, "Name of the vault", "Family files");
  await press(p, "Save");
  const named = (x) => async () => (await home(x), x.$eval(".crumbs .here", (e) => e.textContent.trim() === "Family files"));
  await until("the name above the files", named(p));
  await go(p, "Settings");
  // The content index looks at the history first, and the page still hears of
  // the change.
  await go(q, "Settings");
  await press(q, "Build the index again");
  await until("the name on the second browser", named(q));
  await shot(p, "21-settings");
  // The saved kit gets the present storage locations; the new file works.
  await go(p, "Settings");
  await button(p, "Change the passphrase");
  const [, renewIn] = await p.$$('input[type="file"]');
  await renewIn.uploadFile(join(downloads, kit));
  await see(p, "The new file was saved");
  const renewed = await until("the renewed kit", () => readdirSync(downloads).find((f) => f.endsWith("-renewed.txt")));
  const [testIn] = await p.$$('input[type="file"]');
  await testIn.uploadFile(join(downloads, renewed));
  await see(p, "This file passed the test.");
  await shot(p, "23-recovery");
  // Only a kit with a passphrase asks for it, and a wrong one can be mended.
  await go(p, "Trash");
  await go(p, "Settings");
  await button(p, "Change the passphrase");
  await (await p.waitForSelector('.standing input[type="file"]')).uploadFile(locked);
  await see(p, "This kit has a passphrase");
  await field(p, "Kit passphrase", "not these words");
  await press(p, "Continue");
  await until("the refusal of a wrong kit passphrase", () => p.$('.dialog [role="alert"]'));
  await shot(p, "26-kit-passphrase");
  await field(p, "Kit passphrase", "kit words apart");
  await press(p, "Continue");
  await see(p, "This file passed the test.");
  await gone(p, "This kit has a passphrase");
  await go(p, "Storage and copies");
  await see(p, "There is only one copy");
  await see(p, "Not checked as a whole yet");
  await shot(p, "16-storage");
  if (shots) {
    await home(q);
    await pick(q, "Folder Holiday");
    await pick(q, "photo.png");
    await until("the preview there", () => q.$(".show img"));
    await shot(q, "25-panel");
  }
  step("a second browser paired; a wrong code was refused");

  // A phone: a coarse pointer and a narrow window.
  phone = await browser("phone", { "ui.primaryPointerCapabilities": 1, "ui.allPointerCapabilities": 1 });
  const m = phone.p;
  await m.setViewport({ width: 390, height: 844 });
  await signIn(m);
  await see(m, "Your account has a vault already");
  if ((await suggested(m)) !== "Join an existing vault") throw new Error("the wrong choice is suggested");
  await field(m, "Name of this device", "Phone");
  await press(m, "Join an existing vault");
  await press(m, "Show the code");
  const phoneCode = await (await m.waitForSelector(".code")).evaluate((e) => e.textContent.trim());
  await go(p, "Devices");
  await press(p, "Enter its code");
  await field(p, "Code on the new device", phoneCode);
  await field(p, "Name for the device", "Phone");
  await press(p, "Approve");
  await see(m, "Protect this device");
  await field(m, "Unlock passphrase", PASS);
  await field(m, "Repeat it", PASS);
  await shot(m, "30-phone-pass");
  await press(m, "Open the vault");
  // One tap opens a folder and a file; the row has its own actions.
  await (await row(m, "Folder Holiday")).click();
  await row(m, "photo.png");
  await sleep(500);
  await shot(m, "31-phone-list");
  const flaws = await m.evaluate(() =>
    [...document.querySelectorAll("button, .input, [role=option]")]
      .filter((e) => e.offsetParent && (e.getBoundingClientRect().height < 43.5 || !(e.getAttribute("aria-label") || e.innerText || e.placeholder).trim()))
      .map((e) => e.outerHTML.slice(0, 120)),
  );
  if (flaws.length || (await m.evaluate(() => document.documentElement.scrollWidth > innerWidth))) throw new Error(`the phone layout: ${flaws.join("\n")}`);
  await press(m, "Actions for photo.png");
  const offers = () => offered(m, "Move to…");
  await until("the actions of the row", offers);
  for (let i = 0; i < 8; i++) {
    await sleep(500);
    if (!(await offers())) throw new Error(`the menu closed by itself after ${i / 2} s`);
  }
  await shot(m, "32-phone-actions");
  await m.keyboard.press("Escape");
  await until("the closed menu", async () => !(await offers()));
  await (await row(m, "photo.png")).click();
  await until("the preview after one tap", () => m.$(".panel .show img"));
  await shot(m, "33-phone-panel");
  // Back closes the preview and keeps the folder.
  await m.evaluate(() => history.back());
  await until("Back closes the preview", async () => !(await m.$(".panel")));
  await (await row(m, "photo.png")).click();
  await until("the preview again", () => m.$(".panel"));
  await press(m, "Close the preview");
  await until("the closed preview", async () => !(await m.$(".panel")));
  // The menu with the other places closes on Escape and on a tap beside it.
  const side = () => offered(m, "Settings");
  await press(m, "More");
  await until("the open menu", side);
  await shot(m, "34-phone-menu");
  await m.keyboard.press("Escape");
  await until("Escape closes the menu", async () => !(await side()));
  await press(m, "More");
  await until("the open menu", side);
  await m.mouse.click(60, 300);
  await until("a tap closes the menu", async () => !(await side()));
  for (const v of ["Devices", "Settings"]) {
    await press(m, "More");
    await choice(m, v);
    await sleep(400);
    await shot(m, `35-phone-${v.toLowerCase()}`);
    if (await m.evaluate(() => document.documentElement.scrollWidth > innerWidth)) throw new Error(`${v} is wider than the phone`);
  }
  await phone.b.close();
  phone = null;
  step("a phone joined; one tap opens, and every control is large enough and has a name");

  // A headless client joins and makes the streaming copy of a video that
  // no browser decodes by itself.
  const drive = (...a) => {
    const lines = execFileSync(process.env.DRIVE_BIN, ["--json", ...a], { encoding: "utf8" }).trim().split("\n");
    return JSON.parse(lines.at(-1));
  };
  const asked = drive("pair", "--service", url, "--token-file", join(work, "token"), "--passphrase-file", join(work, "pass"), "--label", "Home server", "--capabilities", "read,derive");
  await go(p, "Devices");
  await press(p, "Enter its code");
  await field(p, "Code on the new device", asked.fingerprint);
  await field(p, "Name for the device", "Home server");
  await press(p, "Approve");
  await see(p, "Home server");
  drive("pair-wait", "--timeout", "30");
  await home(p);
  await pick(p, "Folder Holiday");
  await choose(p, ["tour.mkv"]);
  await pick(p, "tour.mkv");
  // The other computer makes the poster; the open panel shows it by itself.
  await until("the poster without another click", () => p.$(".show img"), 60000);
  await until("the streaming copy", async () => {
    await press(p, "Play");
    await p.waitForFunction(() => /Playing the streaming copy|converts it/.test(document.querySelector(".panel").innerText));
    if (await p.evaluate(() => document.body.innerText.includes("Playing the streaming copy, 1280 by 720"))) return true;
    await press(p, "Stop");
    await sleep(500);
  }, 60000);
  const copy = await until("the copy to play", () =>
    p.evaluate(async () => {
      const v = document.querySelector("video");
      if (!v || !(v.duration > 19)) return null;
      v.currentTime = 15;
      await new Promise((r) => v.addEventListener("seeked", r, { once: true }));
      return { at: v.currentTime, w: v.videoWidth };
    }),
  );
  if (copy.w !== 1280 || Math.abs(copy.at - 15) > 0.5) throw new Error(`the copy: ${JSON.stringify(copy)}`);
  // The scrub sheet shows the place under the pointer; a press goes there.
  const track = await until("the scrub sheet", () => p.$(".scrub input"));
  const line = await track.boundingBox();
  await p.mouse.move(line.x + line.width * 0.52, line.y + line.height / 2);
  const moment = await until("the picture of the place", () => p.$eval(".scrub .moment", (e) => e.textContent).catch(() => null));
  if (!/^0:(09|10|11)$/.test(moment)) throw new Error(`the place under the pointer: ${moment}`);
  await p.mouse.click(line.x + line.width * 0.26, line.y + line.height / 2);
  const there = await until("the player to go there", () => p.$eval("video", (v) => (v.currentTime < 10 && !v.seeking ? v.currentTime : null)));
  if (there < 3 || there > 8) throw new Error(`the press went to ${there}`);
  const cut = await p.$eval(".panel .show", (e) => e.scrollHeight > e.clientHeight + 1);
  if (cut) throw new Error("the player or the line that says what plays is cut off");
  await shot(p, "20-streaming-copy");
  await press(p, "Play the original");
  await see(p, "converts it while it plays");
  await press(p, "Play the streaming copy");
  await until("the copy again", () => p.$(".show video"));
  await press(p, "Stop");
  step("played and sought the streaming copy that another computer made");

  // The other computer also reads what a text says; the search here finds
  // it, and no address holds the query. What was sent is searched afterwards.
  writeFileSync(join(files, "essay.txt"), "On the Marmaladeworks of the north\n");
  await choose(p, ["essay.txt"]);
  await row(p, "essay.txt");
  const sent = [];
  const listen = (r) => sent.push(r.url());
  p.on("request", listen);
  await p.type('input[type="search"]', "marmalade");
  await until("the file by its text", async () => (await p.$$eval('[role="option"]', (l) => l.map((e) => e.innerText))).some((t) => t.includes("essay.txt") && t.includes("in its text")), 60000);
  await shot(p, "20-content");
  await go(p, "Settings");
  await until("the state of the index", () => p.evaluate(() => /The content of ([1-9]\d*) of \d+ files is indexed/.test(document.body.innerText)));
  await press(p, "Build the index again");
  await until("the whole index", () => p.evaluate(() => { const m = /The content of (\d+) of (\d+) files is indexed/.exec(document.body.innerText); return m && m[1] === m[2]; }), 90000);
  p.off("request", listen);
  if (sent.some((s) => /marmal/i.test(s))) throw new Error("the query left the browser");
  step("found a file by what it says, and built the index again");

  // The owner pauses the other computer, and it says that it follows.
  await go(p, "Devices");
  await see(p, "since it started");
  await press(p, "Limits");
  await field(p, "Most processor cores", "2");
  await press(p, "Set");
  await see(p, "at most 2 processor cores");
  await press(p, "Pause");
  await until("the worker to follow", () => p.evaluate(() => document.body.innerText.includes("Paused.") && !document.body.innerText.includes("has not confirmed")), 60000);
  await shot(p, "20-worker");
  await press(p, "Let it work");
  await until("the worker to go on", () => p.evaluate(() => document.body.innerText.includes("Idle.")), 60000);
  step("limited, paused and released the other computer");

  // A computer with a slow line uploads: its picture shows here before the
  // file is saved, marked, and the file takes its place afterwards.
  const laptop = (...a) => {
    const env = { ...process.env, DRIVE_HOME: process.env.DRIVE_HOME_2 };
    return JSON.parse(execFileSync(process.env.DRIVE_BIN, ["--json", ...a], { encoding: "utf8", env }).trim().split("\n").at(-1));
  };
  const joins = laptop("pair", "--service", url, "--token-file", join(work, "token"), "--passphrase-file", join(work, "pass"), "--label", "Laptop", "--capabilities", "read,contribute,derive");
  await go(p, "Devices");
  await press(p, "Enter its code");
  await field(p, "Code on the new device", joins.fingerprint);
  await field(p, "Name for the device", "Laptop");
  await press(p, "Approve");
  await see(p, "Laptop");
  laptop("pair-wait", "--timeout", "30");
  ff("-f", "lavfi", "-i", "nullsrc=s=1600x1200,geq=random(1)*255:128:128", "-frames:v", "1", join(files, "slow.png"));
  laptop("limit", "--upload", "100K");
  laptop("upload", join(files, "slow.png"), "/Holiday");
  await home(p);
  await pick(p, "Folder Holiday");
  await until("the provisional preview", () => p.evaluate(() => {
    const u = document.querySelector(".uploading");
    return u?.querySelector("img")?.naturalWidth > 0 && u.innerText.includes("slow.png") && u.innerText.includes("Provisional preview, not saved yet.") && u.innerText.includes("from Laptop");
  }), 60000);
  if ((await p.$$eval('[role="option"]', (l) => l.map((e) => e.innerText))).some((t) => t.includes("slow.png"))) throw new Error("a file that is not saved shows as one");
  await shot(p, "21-uploading");
  laptop("limit", "--upload", "none");
  await row(p, "slow.png");
  await until("the end of the provisional preview", async () => !(await p.$(".uploading")));
  step("saw a file that another computer was still uploading");

  if (shots) {
    await home(p);
    await pick(p, "Folder Holiday");
    await row(p, "photo.png");
    await pick(p, "photo.png");
    await until("the preview", () => p.$(".show img"));
    await shot(p, "17-again");
    await p.setViewport({ width: 420, height: 800 });
    await sleep(300);
    await pick(p, "photo.png");
    await until("the preview over the list", () => p.$(".panel .show img"));
    await shot(p, "18-narrow-panel");
    await press(p, "Close the preview");
    await shot(p, "19-narrow");
    for (const v of ["Transfers", "Storage and copies", "Settings"]) {
      await press(p, "More");
      await choice(p, v);
      await sleep(400);
      await shot(p, `24-narrow-${v.split(" ")[0].toLowerCase()}`);
    }
  }

  // Locking leaves nothing on the page.
  await p.setViewport({ width: 1280, height: 800 });
  await press(p, "Lock");
  await see(p, "Unlock passphrase");
  if (await p.evaluate(() => document.documentElement.outerHTML.match(/Holiday|Family files/))) throw new Error("a name is on the locked page");
  step("locked; no name is left on the page");
  if (problems.length) throw new Error(`the console shows problems:\n${[...new Set(problems)].join("\n")}`);
  console.log("E2E PASS");
} catch (e) {
  console.error(e.stack.split("\n").filter((l) => !/node_modules|chrome:/.test(l)).join("\n"));
  console.error(`console: ${[...new Set(problems)].join("\n")}`);
  for (const [n, b] of [["one", one], ["two", two], ["phone", phone]]) {
    if (!b) continue;
    console.error(`-- page ${n}:\n${await b.p.evaluate(() => document.body.innerText.slice(0, 1500)).catch(() => "")}`);
    await b.p.screenshot({ path: join(shots ?? work, `failed-${n}.png`) }).catch(() => {});
  }
  process.exitCode = 1;
} finally {
  await Promise.all([one.b.close(), two?.b.close(), phone?.b.close()].map((x) => x?.catch?.(() => {})));
}
