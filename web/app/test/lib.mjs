// What the browser tests share: Firefox, and finding things on a page as
// assistive technology does.

import { mkdirSync, writeFileSync } from "node:fs";
import http from "node:http";
import { join } from "node:path";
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
      ...prefs,
    },
  });
  const p = (await b.pages())[0] ?? (await b.newPage());
  p.on("console", (m) => {
    // A font that was still on its way when the page changed (NS_BINDING_ABORTED).
    if (/downloadable font: download failed.*status=2152398850/.test(m.text())) return;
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
export const button = (p, name) => p.waitForSelector(`::-p-xpath(//button[normalize-space()=${JSON.stringify(name)} or @aria-label=${JSON.stringify(name)}])`, { visible: true });
export const press = async (p, name) => {
  const b = await button(p, name);
  await p.waitForFunction((x) => !x.disabled, {}, b);
  await b.click();
};
/** A place in the sidebar, whatever its count says. */
export const go = async (p, name) => {
  const h = await p.waitForSelector(`::-p-xpath(//nav[@aria-label="Vault"]//button[starts-with(@aria-label, ${JSON.stringify(name)}) or normalize-space()=${JSON.stringify(name)}])`, { visible: true });
  await h.click();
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
export const row = (p, name) => p.waitForSelector(`::-p-xpath(//*[@role="option"][contains(@aria-label, ${JSON.stringify(name)})])`, { visible: true });
/** Clicks a row once no dialog covers the page. A list that arrives draws
 * its rows anew; the click then goes to the new row, as a person's would. */
export const pick = async (p, name, options) => {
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
export const choose = async (p, names) => {
  const h = await p.waitForSelector('input[type="file"][multiple]');
  await h.uploadFile(...names.map((n) => join(files, n)));
};
export async function menu(p, name, item) {
  await press(p, name);
  const h = await p.waitForSelector(`::-p-xpath(//*[@role="menuitem"][normalize-space()=${JSON.stringify(item)}])`, { visible: true });
  await h.click();
}
/** Whether a person sees an item of a menu: it is on top, in the window. */
export const offered = (p, item) =>
  p.evaluate((t) => [...document.querySelectorAll('[role="menuitem"]')].some((e) => {
    const r = e.getBoundingClientRect();
    return e.innerText.trim() === t && r.width > 0 && e.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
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

/** Creates a vault on a new browser and leaves its kit for later. */
export async function newVault(p, name = "First browser") {
  await signIn(p);
  await field(p, "Name of this device", name);
  await press(p, "Create a new vault");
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
  await p.waitForFunction(() => document.querySelector(".frame") || document.body.innerText.includes("Later"));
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
 * says so, `{drop}` ends the connection, `{status}` answers itself, and
 * `{rate}` sends the answer at that many bytes per second.
 */
export function relay(port, target) {
  const rules = { of: () => null };
  const server = http.createServer(async (req, res) => {
    const parts = [];
    try {
      for await (const c of req) parts.push(c);
    } catch {
      return;
    }
    let open = true;
    res.on("close", () => (open = false));
    let rule;
    while ((rule = rules.of(req))?.hang && open) await sleep(50);
    if (!open) return;
    if (rule?.drop) return req.socket.destroy();
    if (rule?.status) return void res.writeHead(rule.status).end();
    const to = new URL(req.url, target);
    const out = http.request(to, { method: req.method, headers: req.headers }, async (r) => {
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
    console.error(e.stack.split("\n").filter((l) => !/node_modules|chrome:/.test(l)).join("\n"));
    console.error(`console: ${[...new Set(problems)].join("\n")}`);
    console.error(`-- page:\n${await one.p.evaluate(() => document.body.innerText.slice(0, 1500)).catch(() => "")}`);
    await one.p.screenshot({ path: join(shots ?? work, `failed-${name}.png`) }).catch(() => {});
    process.exitCode = 1;
  } finally {
    await one.b.close().catch(() => {});
  }
}

/** The top folder of the vault. */
export const home = async (p) => (await p.waitForSelector(".nav.vault", { visible: true })).click();
