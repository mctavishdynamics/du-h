// Drives the browser client in Firefox as a person does.
//
//   node test/e2e.mjs <service url> <work folder>
//
// SHOTS=<folder> also saves screenshots of the surfaces.

import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import puppeteer from "puppeteer-core";

const [url, work] = process.argv.slice(2);
const shots = process.env.SHOTS;
const files = join(work, "files");
const downloads = join(work, "downloads");
for (const d of [files, downloads, shots].filter(Boolean)) mkdirSync(d, { recursive: true });

function pattern(length, marker) {
  const out = Buffer.alloc(length);
  let x = 7;
  for (let i = 0; i < length; i++) {
    x = (Math.imul(x, 1103515245) + 12345) >>> 0;
    out[i] = i % 64 < marker.length ? marker.charCodeAt(i % 64) : x >>> 16;
  }
  return out;
}
const big = pattern(20 * 1024 * 1024 + 777, "E2E-PLAINTEXT");
writeFileSync(join(files, "big.bin"), big);
writeFileSync(join(files, "report.txt"), "E2E-PLAINTEXT first report\n");
const ff = (...a) => execFileSync("/usr/bin/ffmpeg", ["-loglevel", "error", "-y", ...a]);
ff("-f", "lavfi", "-i", "testsrc=size=1400x900:rate=1", "-frames:v", "1", join(files, "photo.png"));
ff("-f", "lavfi", "-i", "testsrc=size=480x270:rate=24", "-t", "6", "-c:v", "libvpx", "-b:v", "900k", join(files, "clip.webm"));

// Firefox cannot decode this one, so only the streaming copy plays.
ff("-f", "lavfi", "-i", "testsrc=size=1920x1080:rate=24", "-t", "20", "-vf", "noise=alls=40:allf=t+u", "-c:v", "mpeg4", "-b:v", "8M", join(files, "tour.mkv"));

const problems = [];
const started = Date.now();
const step = (t) => console.log(`${((Date.now() - started) / 1000).toFixed(1).padStart(5)} s  ${t}`);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function browser(name, prefs = {}) {
  const b = await puppeteer.launch({
    browser: "firefox",
    executablePath: "/usr/bin/firefox",
    headless: true,
    userDataDir: join(work, `profile-${name}`),
    defaultViewport: { width: 1280, height: 800 },
    extraPrefsFirefox: {
      "browser.download.folderList": 2,
      "browser.download.dir": downloads,
      "browser.download.useDownloadDir": true,
      "browser.download.always_ask_before_handling_new_types": false,
      "media.autoplay.default": 0,
      "media.autoplay.blocking_policy": 0,
      "dom.disable_beforeunload": true,
      ...prefs,
    },
  });
  const p = (await b.pages())[0] ?? (await b.newPage());
  p.on("console", (m) => {
    if (m.type() === "error" || /Content-Security-Policy/i.test(m.text())) problems.push(`${name}: ${m.text()}`);
  });
  // Firefox writes this when it gives up a video that it cannot decode,
  // which the steps do on purpose; the worker answered and saw a cancel.
  const givenUp = /^Failed to load ‘’\. A ServiceWorker intercepted/;
  p.on("pageerror", (e) => givenUp.test(e.message) || problems.push(`${name}: ${e.message}`));
  await p.evaluateOnNewDocument(() => addEventListener("unhandledrejection", (e) => console.error(`unhandled: ${e.reason?.op}`)));
  p.setDefaultTimeout(15000);
  return { b, p };
}

/** Waits for an element by role and name, as assistive technology sees it. */
const button = (p, name) => p.waitForSelector(`::-p-xpath(//button[normalize-space()=${JSON.stringify(name)} or @aria-label=${JSON.stringify(name)}])`, { visible: true });
const press = async (p, name) => {
  const b = await button(p, name);
  await p.waitForFunction((x) => !x.disabled, {}, b);
  await b.click();
};
/** A place in the sidebar, whatever its count says. */
const go = async (p, name) => {
  const h = await p.waitForSelector(`::-p-xpath(//nav[@aria-label="Vault"]//button[starts-with(@aria-label, ${JSON.stringify(name)}) or normalize-space()=${JSON.stringify(name)}])`, { visible: true });
  await h.click();
};
const see = (p, text) => p.waitForFunction((t) => document.body.innerText.includes(t), {}, text);
const gone = (p, text) => p.waitForFunction((t) => !document.body.innerText.includes(t), {}, text);
const field = async (p, label, text) => {
  const h = await p.waitForSelector(`::-p-xpath(//label[starts-with(normalize-space(), ${JSON.stringify(label)})]//input | //input[@id=//label[starts-with(normalize-space(), ${JSON.stringify(label)})]/@for])`, { visible: true });
  await h.focus();
  await h.evaluate((e) => e.select());
  await h.type(text);
};
const shot = async (p, name) => shots && (await p.screenshot({ path: join(shots, `${name}.png`) }));
const row = (p, name) => p.waitForSelector(`::-p-xpath(//*[@role="option"][contains(@aria-label, ${JSON.stringify(name)})])`, { visible: true });
/** Clicks a row once no dialog covers the page. A list that arrives draws
 * its rows anew; the click then goes to the new row, as a person's would. */
const pick = async (p, name, options) => {
  for (let tries = 3; ; tries--) {
    const h = await row(p, name);
    await p.waitForFunction(() => !document.querySelector(".dialog") && getComputedStyle(document.body).pointerEvents !== "none");
    try {
      return await h.click(options);
    } catch (e) {
      if (tries === 1 || !/detached/.test(e.message)) throw e;
    }
  }
};
const choose = async (p, names) => {
  const h = await p.waitForSelector('input[type="file"][multiple]');
  await h.uploadFile(...names.map((n) => join(files, n)));
};
async function menu(p, name, item) {
  await press(p, name);
  const h = await p.waitForSelector(`::-p-xpath(//*[@role="menuitem"][normalize-space()=${JSON.stringify(item)}])`, { visible: true });
  await h.click();
}
/** Whether a person sees an item of a menu: it is on top, in the window. */
const offered = (p, item) =>
  p.evaluate((t) => [...document.querySelectorAll('[role="menuitem"]')].some((e) => {
    const r = e.getBoundingClientRect();
    return e.innerText.trim() === t && r.width > 0 && e.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
  }), item);
async function until(what, f, ms = 30000) {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(100)) {
    const r = await f();
    if (r) return r;
  }
  throw new Error(`timed out: ${what}`);
}

async function signIn(p) {
  await p.goto(url);
  await press(p, "Sign in");
}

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
  await see(p, "This account has no vault yet; create one first");
  await press(p, "Create a new vault");
  await see(p, "What this server sees");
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
  await see(p, "The kit works.");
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
  await field(p, "Name", "Holiday");
  await press(p, "Create");
  await pick(p, "Folder Holiday", { count: 2 });
  await see(p, "This folder is empty");
  await choose(p, ["big.bin", "report.txt", "photo.png", "clip.webm"]);
  for (const n of ["big.bin", "report.txt", "photo.png", "clip.webm"]) await row(p, n);
  await until("a thumbnail in the list", () => p.$('[role="option"] img.thumb'));
  await see(p, "20.0 MiB");
  await shot(p, "05-list");
  step("uploaded four files; the browser made the preview of the photo");

  // The panel, a whole read back, and a verified download.
  await pick(p, "photo.png", { count: 2 });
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
  await press(p, "Close the preview");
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
  await menu(p, "Actions", "Version history");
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
  await see(p, "The recovery kit works");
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
  await p.focus('[role="listbox"]');
  await p.keyboard.press("F2");
  await field(p, "Name", "Bericht.txt");
  await press(p, "Rename");
  await row(p, " Bericht.txt,");
  await pick(p, "Bericht.txt");
  await p.focus('[role="listbox"]');
  await p.keyboard.press("Delete");
  await see(p, "is in the trash");
  await press(p, "Undo");
  await row(p, "Bericht.txt");
  await p.type('input[type="search"]', "BERICHT");
  await see(p, "1 match on this device");
  await row(p, "Bericht.txt");
  await press(p, "Clear search");
  await press(p, "Show as grid");
  await until("tiles", () => p.$(".tile img"));
  await shot(p, "10-grid");
  await press(p, "Show as list");
  step("renamed, trashed, undid and searched with the keyboard");

  // An upload that a reload interrupts, resumed with the same file.
  writeFileSync(join(files, "slow.bin"), pattern(40 * 1024 * 1024, "E2E-PLAINTEXT"));
  await go(p, "Transfers");
  await p.select("select", "5242880");
  await go(p, "Holiday");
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
  await see(p, "may now open this vault");
  await see(q, "Protect this device");
  await field(q, "Unlock passphrase", PASS);
  await field(q, "Repeat it", PASS);
  await press(q, "Open the vault");
  await pick(q, "Folder Holiday", { count: 2 });
  await until("the preview on the second browser", () => q.$('[role="option"] img.thumb'));
  for (const v of ["Trash", "Devices", "Settings"]) {
    await go(q, v);
    await sleep(300);
    await shot(q, `15-${v.toLowerCase()}`);
  }
  // The new passphrase is typed twice.
  await go(p, "Settings");
  await press(p, "Change the passphrase");
  await field(p, "New unlock passphrase", "another good passphrase");
  await field(p, "Repeat the new passphrase", "another good passphrasf");
  await press(p, "Change it");
  await see(p, "The two entries differ.");
  await shot(p, "22-passphrase");
  await press(p, "Cancel");
  // The owner names the vault; the second browser reads the name.
  await go(p, "Settings");
  await field(p, "Name of the vault", "Family files");
  await press(p, "Save");
  await until("the name in the sidebar", () => p.$eval(".nav.vault", (e) => e.textContent.trim() === "Family files"));
  await q.evaluate(() => dispatchEvent(new Event("online")));
  await until("the name on the second browser", () => q.$eval(".nav.vault", (e) => e.textContent.trim() === "Family files"));
  await shot(p, "21-settings");
  // The saved kit gets the present storage locations; the new file works.
  await go(p, "Settings");
  await button(p, "Change the passphrase");
  const [, renewIn] = await p.$$('input[type="file"]');
  await renewIn.uploadFile(join(downloads, kit));
  await see(p, "The new kit was saved");
  const renewed = await until("the renewed kit", () => readdirSync(downloads).find((f) => f.endsWith("-renewed.txt")));
  const [testIn] = await p.$$('input[type="file"]');
  await testIn.uploadFile(join(downloads, renewed));
  await see(p, "The kit works.");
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
  await see(p, "The kit works.");
  await gone(p, "This kit has a passphrase");
  await go(p, "Storage and copies");
  await see(p, "There is only one copy");
  await see(p, "Not checked as a whole yet");
  await shot(p, "16-storage");
  if (shots) {
    await go(q, "Holiday");
    await pick(q, "photo.png", { count: 2 });
    await until("the dark preview", () => q.$(".show img"));
    await shot(q, "25-dark-panel");
    await press(q, "Close the preview");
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
  // The closed menu of the toolbar has the same items, so any visible one.
  const offers = () => offered(m, "Move to a folder");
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
  // The sidebar closes on Escape and on a tap beside it.
  const side = () => m.$(".sidebar.open");
  await press(m, "Vault menu");
  await until("the open sidebar", side);
  await shot(m, "34-phone-menu");
  await m.keyboard.press("Escape");
  await until("Escape closes the sidebar", async () => !(await side()));
  await press(m, "Vault menu");
  await until("the open sidebar", side);
  await m.mouse.click(370, 500);
  await until("a tap closes the sidebar", async () => !(await side()));
  for (const v of ["Devices", "Settings"]) {
    await press(m, "Vault menu");
    await go(m, v);
    await sleep(400);
    await shot(m, `35-phone-${v.toLowerCase()}`);
    if (await m.evaluate(() => document.documentElement.scrollWidth > innerWidth)) throw new Error(`${v} is wider than the phone`);
  }
  await phone.b.close();
  phone = null;
  step("a phone joined; one tap opens, and every control is large enough and has a name");

  // A headless client joins and makes the streaming copy of a video that
  // no browser decodes.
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
  await go(p, "Holiday");
  await choose(p, ["tour.mkv"]);
  await pick(p, "tour.mkv", { count: 2 });
  await until("the streaming copy", async () => {
    await press(p, "Play");
    await p.waitForFunction(() => /Playing the streaming copy|cannot decode/.test(document.querySelector(".panel").innerText));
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
  const cut = await p.$eval(".panel .show", (e) => e.scrollHeight > e.clientHeight + 1);
  if (cut) throw new Error("the player or the line that says what plays is cut off");
  await shot(p, "20-streaming-copy");
  await press(p, "Play the original");
  await see(p, "cannot decode this format");
  await press(p, "Play the streaming copy");
  await until("the copy again", () => p.$(".show video"));
  await press(p, "Stop");
  step("played and sought the streaming copy that another computer made");

  if (shots) {
    await go(p, "Holiday");
    await row(p, "photo.png");
    await p.emulateMediaFeatures?.([{ name: "prefers-color-scheme", value: "dark" }]).catch(() => {});
    await pick(p, "photo.png", { count: 2 });
    await until("the preview", () => p.$(".show img"));
    await shot(p, "17-again");
    await p.setViewport({ width: 420, height: 800 });
    await sleep(300);
    await shot(p, "18-narrow-panel");
    await press(p, "Close the preview");
    await shot(p, "19-narrow");
    for (const v of ["Transfers", "Storage and copies", "Settings"]) {
      await press(p, "Vault menu");
      await go(p, v);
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
