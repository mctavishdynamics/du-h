// What the browser tests share: Firefox, and finding things on a page as
// assistive technology does.

import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import http from "node:http";
import { join } from "node:path";
import { crc32, deflateSync } from "node:zlib";
import puppeteer from "puppeteer-core";

export const [url, work] = process.argv.slice(2);
export const shots = process.env.SHOTS;
export const files = join(work, "files");
export const downloads = join(work, "downloads");
for (const d of [files, downloads, shots].filter(Boolean)) mkdirSync(d, { recursive: true });

export function pattern(length, marker) {
  const out = Buffer.alloc(length);
  let x = 7;
  for (let i = 0; i < length; i++) {
    x = (Math.imul(x, 1103515245) + 12345) >>> 0;
    out[i] = i % 64 < marker.length ? marker.charCodeAt(i % 64) : x >>> 16;
  }
  return out;
}
export const problems = [];
const started = Date.now();
export const step = (t) => console.log(`${((Date.now() - started) / 1000).toFixed(1).padStart(5)} s  ${t}`);
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export async function browser(name, prefs = {}) {
  const b = await puppeteer.launch({
    browser: "firefox",
    executablePath: "/usr/bin/firefox",
    headless: true,
    userDataDir: join(work, `profile-${name}`),
    defaultViewport: { width: 1280, height: 800 },
    extraPrefsFirefox: {
      // Nobody is there to answer whether the page may keep its storage.
      "dom.storageManager.prompt.testing": true,
      "dom.storageManager.prompt.testing.allow": true,
      "browser.download.folderList": 2,
      "browser.download.dir": downloads,
      "browser.download.useDownloadDir": true,
      "browser.download.always_ask_before_handling_new_types": false,
      "media.autoplay.default": 0,
      "media.autoplay.blocking_policy": 0,
      "dom.disable_beforeunload": true,
      // Other programs on this machine add and remove network devices, and
      // Firefox then ends requests that wait.
      "network.notify.changed": false,
      ...(process.env.DARK ? { "ui.systemUsesDarkTheme": 1 } : {}),
      // Nobody has to hear the tests.
      "media.volume_scale": "0.0",
      ...prefs,
    },
  });
  const p = (await b.pages())[0] ?? (await b.newPage());
  // A page that is left while a font still loads; the number is Firefox's
  // code for a request that was stopped.
  const left = /^downloadable font: download failed .* status=2152398850 /;
  // FFmpeg writes this about a file that is no video, which is a step too.
  const refusal = /^\[avformat_open_input_js\] Invalid data found/;
  p.on("console", (m) => {
    if (left.test(m.text()) || refusal.test(m.text())) return;
    if (m.type() === "error" || /Content-Security-Policy/i.test(m.text())) problems.push(`${name}: ${m.text()}`);
  });
  // Firefox writes this when it gives up a video that it cannot decode,
  // which the steps do on purpose; the worker answered and saw a cancel.
  const givenUp = /^Failed to load ‘’\. A ServiceWorker intercepted/;
  p.on("pageerror", (e) => givenUp.test(e.message) || left.test(e.message) || problems.push(`${name}: ${e.message}`));
  await p.evaluateOnNewDocument(() => addEventListener("unhandledrejection", (e) => console.error(`unhandled: ${e.reason?.op}`)));
  p.setDefaultTimeout(30000);
  await p.setViewport({ width: 1280, height: 800 });
  return { b, p };
}

/** Waits for an element by role and name, as assistive technology sees it. */
export const button = (p, name) => p.waitForSelector(`::-p-xpath(//button[normalize-space()=${JSON.stringify(name)} or @aria-label=${JSON.stringify(name)}])`, { visible: true });
export const press = async (p, name) => {
  for (let tries = 3; ; tries--) {
    const b = await button(p, name);
    try {
      await p.waitForFunction((x) => !x.disabled, {}, b);
      return await b.click();
    } catch (e) {
      // The page drew the button anew in between.
      if (tries === 1 || !/detached/.test(e.message)) throw e;
    }
  }
};
/** A question that was answered covers the page until it has gone. */
const uncovered = (p) => p.waitForFunction(() => !document.querySelector(".dialog") && getComputedStyle(document.body).pointerEvents !== "none");
/** A place of the vault: a tab or another button at the foot, or an entry of
 *  the list beside the settings. The pointer goes there before it clicks, as a
 *  hand does. */
export const go = async (p, name) => {
  await uncovered(p);
  const beside = ["Devices", "People", "Storage and copies"].includes(name);
  if (beside) await go(p, "Settings");
  const nav = beside ? "Settings and more" : "Vault";
  for (let tries = 3; ; tries--) {
    const h = await p.waitForSelector(`::-p-xpath(//nav[@aria-label="${nav}"]//button[starts-with(@aria-label, ${JSON.stringify(name)}) or normalize-space()=${JSON.stringify(name)}])`, { visible: true });
    try {
      await h.hover();
      return await h.click();
    } catch (e) {
      // What the foot says about the transfers changes with them.
      if (tries === 1 || !/detached|not clickable/.test(e.message)) throw e;
    }
  }
};
export const see = (p, text) => p.waitForFunction((t) => document.body.innerText.includes(t), {}, text);
export const gone = (p, text) => p.waitForFunction((t) => !document.body.innerText.includes(t), {}, text);
export const field = async (p, label, text) => {
  const h = await p.waitForSelector(`::-p-xpath(//label[starts-with(normalize-space(), ${JSON.stringify(label)})]//input | //input[@id=//label[starts-with(normalize-space(), ${JSON.stringify(label)})]/@for])`, { visible: true });
  await h.focus();
  await h.evaluate((e) => e.select());
  await h.type(text);
};
export const shot = async (p, name) => shots && (await p.screenshot({ path: join(shots, `${name}.png`) }));
/** An item of the open folder, of results or of the trash, in its column. */
export const row = (p, name) => p.waitForSelector(`::-p-xpath(//*[contains(concat(" ", @class, " "), " content ")]//*[@role="option"][contains(@aria-label, ${JSON.stringify(name)})])`, { visible: true });
/** Clicks a row once no dialog covers the page. A list that arrives draws
 * its rows anew; the click then goes to the new row, as a person's would. */
export const pick = async (p, name, options) => {
  for (let tries = 3; ; tries--) {
    const h = await row(p, name);
    await uncovered(p);
    try {
      // Near its beginning: a message lies over the middle of the last rows.
      const { width, height } = await h.boundingBox();
      return await h.click({ offset: { x: Math.min(60, width / 2), y: height / 2 }, ...options });
    } catch (e) {
      if (tries === 1 || !/detached/.test(e.message)) throw e;
    }
  }
};
export const choose = async (p, names) => {
  const h = await p.waitForSelector('input[type="file"][multiple]');
  await h.uploadFile(...names.map((n) => join(files, n)));
};
export async function menu(p, name, item) {
  await press(p, name);
  await choice(p, item);
}
/** Chooses an item of the menu that is open; closed ones have it, too. */
export async function choice(p, item) {
  await until(`the item ${item}`, () => offered(p, item));
  // The menu moves while it opens, so its place counts once it is still.
  const place = () => p.evaluate((t) => {
    for (const e of document.querySelectorAll('[role="menuitem"]')) {
      const r = e.getBoundingClientRect();
      const [x, y] = [r.x + r.width / 2, r.y + r.height / 2];
      if ((e.querySelector("kbd") ? e.innerText.slice(0, e.innerText.lastIndexOf(e.querySelector("kbd").innerText)) : e.innerText).trim() === t && r.width > 0 && e.contains(document.elementFromPoint(x, y))) return [x, y];
    }
  }, item);
  let at;
  await until(`${item} stands still`, async () => {
    const before = at;
    at = await place();
    return at && before?.join() === at.join();
  });
  await p.mouse.click(...at);
}
/** Whether a person sees an item of a menu: it is on top, in the window. */
export const offered = (p, item) =>
  p.evaluate((t) => [...document.querySelectorAll('[role="menuitem"]')].some((e) => {
    const r = e.getBoundingClientRect();
    return (e.querySelector("kbd") ? e.innerText.slice(0, e.innerText.lastIndexOf(e.querySelector("kbd").innerText)) : e.innerText).trim() === t && r.width > 0 && e.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
  }), item);
export async function until(what, f, ms = 30000) {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(100)) {
    const r = await f();
    if (r) return r;
  }
  throw new Error(`timed out: ${what}`);
}

export async function signIn(p) {
  await p.goto(url);
  await press(p, "Sign in");
}

export const PASS = "correct horse battery";

/** Opens the page of a new device up to the code that it shows. `how` is the
 *  way in which it joins. */
export async function askToJoin(p, name, how = "Keep it in this browser") {
  await field(p, "Name of this device", name);
  await press(p, "Join an existing vault");
  await (await p.waitForSelector(`::-p-xpath(//label[contains(normalize-space(), ${JSON.stringify(how)})]//input)`)).click();
  await press(p, "Show the code");
  return codeOf(p);
}
export const codeOf = async (p) => (await p.waitForSelector(".code", { visible: true })).evaluate((e) => e.textContent.trim());

/** Agrees to what the recovery of a new vault depends on. */
export async function agree(p) {
  const xpath = `//label[contains(normalize-space(), "I understand and agree")]//input`;
  await (await p.waitForSelector(`::-p-xpath(${xpath})`)).click();
}

/** Creates a vault on a new browser and leaves its kit for later. */
export async function newVault(p, name = "First browser") {
  await signIn(p);
  await field(p, "Name of this device", name);
  await press(p, "Create a new vault");
  await agree(p);
  await press(p, "Continue");
  await field(p, "Unlock passphrase", PASS);
  await field(p, "Repeat it", PASS);
  await press(p, "Create the vault");
  await see(p, "Save the recovery kit");
  await press(p, "Later");
  await see(p, "This folder is empty");
}

export async function unlock(p, pass = PASS) {
  await field(p, "Unlock passphrase", pass);
  await press(p, "Unlock");
  // A kit that was never saved is offered once more.
  // Making the key from the passphrase is slow by design, more so on a busy computer.
  await p.waitForFunction(() => document.querySelector(".frame") || document.body.innerText.includes("Later"), { timeout: 60000 });
  if (!(await p.$(".frame"))) await press(p, "Later");
  await p.waitForSelector(".frame");
}

export const make = (name, bytes) => writeFileSync(join(files, name), bytes);

/** What a transfer says, or nothing when it is not listed. */
export const job = (p, name) =>
  p.evaluate((n) => {
    const j = [...document.querySelectorAll(".job")].find((x) => x.querySelector(".name-link").textContent === n);
    return j && { text: j.querySelector(".what .small").textContent.trim(), done: Number(j.querySelector("[role=progressbar]")?.getAttribute("aria-valuenow") ?? 0) };
  }, name);
export const says = (p, name, word, ms) => until(`${name}: ${word}`, async () => (await job(p, name))?.text.startsWith(word), ms);

/**
 * Stands between the browser and the service. `rules.of(request)` answers
 * null, or what happens to it: `{hang}` holds it for as long as the rule
 * says so, `{drop}` ends the connection, `{status}` answers itself, with a
 * `{body}` when there is one, `{edit}` changes the text of the answer, and
 * `{rate}` sends the answer at that many bytes per second.
 */
export function relay(port, target) {
  const rules = { of: () => null, seen: () => {} };
  const server = http.createServer(async (req, res) => {
    const parts = [];
    try {
      for await (const c of req) parts.push(c);
    } catch {
      return;
    }
    rules.seen(req, parts);
    let open = true;
    res.on("close", () => (open = false));
    let rule;
    while ((rule = rules.of(req))?.hang && open) await sleep(50);
    if (!open) return;
    if (rule?.drop) return req.socket.destroy();
    if (rule?.status) return void res.writeHead(rule.status, rule.body ? { "content-type": "application/zip" } : {}).end(req.method === "HEAD" ? undefined : rule.body);
    const to = new URL(req.url, target);
    if (rule?.edit) delete req.headers["accept-encoding"];
    const out = http.request(to, { method: req.method, headers: req.headers }, async (r) => {
      if (rule?.edit) {
        const got = [];
        for await (const c of r) got.push(c);
        const body = Buffer.from(rule.edit(Buffer.concat(got).toString()));
        return void res.writeHead(r.statusCode, { ...r.headers, "content-length": body.length }).end(body);
      }
      res.writeHead(r.statusCode, r.headers);
      if (!rule?.rate) return void r.pipe(res);
      const from = Date.now();
      let sent = 0;
      for await (const c of r)
        for (let i = 0; i < c.length && open; i += 4096) {
          const some = c.subarray(i, i + 4096);
          res.write(some);
          sent += some.length;
          const early = (sent / rule.rate) * 1000 - (Date.now() - from);
          if (early > 20) await sleep(early);
        }
      res.end();
    });
    out.on("error", () => req.socket.destroy());
    out.end(Buffer.concat(parts));
  });
  server.listen(port, "127.0.0.1");
  server.unref();
  return rules;
}

/** Runs the steps with one browser; a failure shows the page. */
export async function steps(name, prefs, run) {
  const one = await browser(name, prefs);
  try {
    await run(one.p);
    if (problems.length) throw new Error(`the console shows problems:\n${[...new Set(problems)].join("\n")}`);
    console.log("PASS");
  } catch (e) {
    console.error(e.message);
    console.error(e.stack.split("\n").filter((l) => !/node_modules|chrome:/.test(l)).join("\n"));
    console.error(`console: ${[...new Set(problems)].join("\n")}`);
    for (const f of one.p.frames()) console.error(`-- page ${f.url()}:\n${await f.evaluate(() => document.body.innerText.slice(0, 1500)).catch(() => "")}`);
    await one.p.screenshot({ path: join(shots ?? work, `failed-${name}.png`) }).catch(() => {});
    process.exitCode = 1;
  } finally {
    await one.b.close().catch(() => {});
  }
  // A connection of the relay that nobody ended would keep the program here.
  process.exit();
}

/** Asks the caller for what no page can do, and waits until it is done. */
export async function help(what = "", ms = 60_000) {
  // In one step, so that the caller never reads half of it.
  writeFileSync(join(work, "asked.new"), what);
  renameSync(join(work, "asked.new"), join(work, "asked"));
  await until(`the help: ${what}`, () => !existsSync(join(work, "asked")), ms);
}
/** Adds an item to the selection, which a click alone does not do with a
 *  folder: that opens it. */
export async function mark(p, name) {
  await p.keyboard.down("Control");
  await pick(p, name);
  await p.keyboard.up("Control");
}
/** Chooses a folder in the dialog that asks for one. */
export const into = async (p, name) => (await p.waitForSelector(`::-p-xpath(//*[contains(@class,"dialog")]//*[@role="option"][.//span[normalize-space()=${JSON.stringify(name)}]])`, { visible: true })).click();
/** Types a name into the field that stands in the place of the item. */
export async function call(p, name) {
  const h = await p.waitForSelector(".name-field", { visible: true });
  await until("the field takes the keyboard", () => h.evaluate((e) => document.activeElement === e));
  await h.evaluate((e) => e.select());
  await h.type(name);
  await h.press("Enter");
}
/** Makes a folder in the top one and waits until it is saved. */
export async function newFolder(p, name) {
  await home(p);
  await press(p, "New folder");
  await call(p, name);
  await row(p, `Folder ${name}`);
  await until("the saved folder", () => p.evaluate(() => !document.querySelector(".saving")));
}
/** Types the words that a decision asks for. */
export async function giveUp(p) {
  const words = await (await p.waitForSelector(".dialog label b")).evaluate((e) => e.textContent);
  await field(p, "Type", "abandon");
  if (!(await p.$eval(".dialog .btn.danger", (b) => b.disabled))) throw new Error("the wrong words are enough");
  await field(p, "Type", words);
  await press(p, "Give it up");
}
/** What this browser keeps of the vault for its next unlock. */
export const kept = (p) =>
  p.evaluate(async () => {
    if (!(await indexedDB.databases()).some((d) => d.name === "drive-kept")) return { chunks: 0, bytes: 0, head: 0, records: 0 };
    const db = await new Promise((ok) => Object.assign(indexedDB.open("drive-kept"), { onsuccess: (e) => ok(e.target.result) }));
    const all = await new Promise((ok) => (db.transaction("chunks").objectStore("chunks").getAll().onsuccess = (e) => ok(e.target.result)));
    db.close();
    const chunks = all.filter((x) => x instanceof Uint8Array);
    const meta = all.find((x) => x.writer);
    return { records: all.length, chunks: chunks.length, bytes: chunks.reduce((n, c) => n + c.length, 0), head: meta?.head ?? 0, writer: meta?.writer };
  });
/** The page reads the history again, as when the network comes back. */
export const look = (p) => p.evaluate(() => void dispatchEvent(new Event("online")));
/** Presses the button whose words begin so. */
export const pressLike = async (p, start) => (await p.waitForSelector(`::-p-xpath(//button[starts-with(normalize-space(), ${JSON.stringify(start)})])`, { visible: true })).click();
/** Approves the device of the caller, which left its code in a file. */
export async function letIn(p, name) {
  await help("ask");
  await go(p, "Devices");
  await press(p, "Enter its code");
  await field(p, "Code on", readFileSync(join(work, "code"), "utf8"));
  await field(p, "Name for the device", name);
  await press(p, "Approve");
  await see(p, `${name} may now open this vault.`);
  await help("join");
}

/** The top folder of the vault. */
export const home = async (p) => {
  await go(p, "Files");
  // Once more leads from an open folder to the top.
  if (await p.$(".crumbs .above, .crumbs .here:not(:first-child)")) await go(p, "Files");
  await p.waitForSelector(".crumbs .here:first-child");
};

/** A PNG picture of one colour, with its opacity from 0 to 255. */
export function png(width, height, [r, g, b, a = 255]) {
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const out = Buffer.alloc(body.length + 8);
    out.writeUInt32BE(data.length, 0);
    body.copy(out, 4);
    out.writeUInt32BE(crc32(body), body.length + 4);
    return out;
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(width, 0);
  head.writeUInt32BE(height, 4);
  head.set([8, 6, 0, 0, 0], 8);
  const line = Buffer.concat([Buffer.from([0]), Buffer.alloc(width * 4, Buffer.from([r, g, b, a]))]);
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", head),
    chunk("IDAT", deflateSync(Buffer.concat(Array.from({ length: height }, () => line)))), chunk("IEND", Buffer.alloc(0)),
  ]);
}

/** A PDF whose pages each hold one line of large text and a coloured bar. It
 *  carries a script and a link, which nothing may run or follow. */
export function pdf(lines) {
  const objects = [
    "<< /Type /Catalog /Pages 2 0 R /OpenAction << /S /JavaScript /JS (app.alert('ran')) >> >>",
    `<< /Type /Pages /Count ${lines.length} /Kids [${lines.map((_, i) => `${4 + i * 2} 0 R`).join(" ")}] >>`,
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
  ];
  lines.forEach((text, i) => {
    const draw = `0.${i + 2} 0.3 0.8 rg 40 500 ${100 + i * 150} 60 re f 0 g BT /F1 48 Tf 40 700 Td (${text}) Tj ET`;
    objects.push(
      `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> >> /Contents ${5 + i * 2} 0 R /Annots [<< /Type /Annot /Subtype /Link /Rect [0 0 595 842] /A << /S /URI /URI (https://example.invalid/) >> >>] >>`,
      `<< /Length ${draw.length} >>\nstream\n${draw}\nendstream`,
    );
  });
  let out = "%PDF-1.4\n";
  const at = objects.map((o, i) => {
    const here = out.length;
    out += `${i + 1} 0 obj\n${o}\nendobj\n`;
    return here;
  });
  const start = out.length;
  out += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n${at.map((n) => `${String(n).padStart(10, "0")} 00000 n \n`).join("")}`;
  return Buffer.from(`${out}trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${start}\n%%EOF\n`);
}

/** Drops a tree of files, given by path, on the open folder. A path that ends
 *  with a stroke is an empty folder. */
export const drop = (p, tree) =>
  p.evaluate((tree) => {
    const top = {};
    for (const [path, text] of Object.entries(tree)) {
      const names = path.split("/").filter(Boolean);
      let at = top;
      names.forEach((n, i) => (at = at[n] ??= i === names.length - 1 && !path.endsWith("/") ? text : {}));
    }
    const entry = (name, v) =>
      typeof v === "string"
        ? { isFile: true, name, file: (ok) => ok(new File([v], name)) }
        : {
            isFile: false, name,
            createReader() {
              let given = false;
              return { readEntries: (ok) => ok(given ? [] : ((given = true), Object.entries(v).map(([n, x]) => entry(n, x)))) };
            },
          };
    const e = new Event("drop", { bubbles: true, cancelable: true });
    e.dataTransfer = { types: ["Files"], getData: () => "", items: Object.entries(top).map(([n, v]) => ({ kind: "file", webkitGetAsEntry: () => entry(n, v) })) };
    document.querySelector(".content").dispatchEvent(e);
  }, tree);

/** The number of the newest revision, as Settings says it. */
export async function revision(p) {
  await go(p, "Settings");
  const n = await until("the revision", () => p.evaluate(() => Number(/Verified history\s*Revision (\d+)/.exec(document.body.innerText)?.[1])));
  return n;
}

/** Goes to a place in the video that plays and tells what is seen there. */
export const at = async (p, t) => {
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
