// The second unlock of a browser goes on from what the first one verified.
//
//   node test/kept.mjs <page url> <work folder>
//
// The caller adds files from another device, "<first number> <count>".
// FILES sets how many, for a measurement.

import { browser, field, go, gone, help, kept, letIn, look, newFolder, newVault, PASS, press, relay, revision, row, see, shot, signIn, sleep, step, steps, unlock, until, url } from "./lib.mjs";

const COUNT = Number(process.env.FILES ?? 300);
const rules = relay(Number(new URL(url).port), process.env.SERVICE);
const size = (p) => p.evaluate(() => Number(document.querySelector('[role="option"]')?.getAttribute("aria-setsize") ?? 0));

/** What a page asks of the history until it shows `files` rows. */
async function opening(p, files, { before = async () => {} } = {}) {
  const asked = { manifests: 0, requests: 0, from: [] };
  rules.seen = (r, parts) => {
    if (!/\/vaults\//.test(r.url)) return;
    asked.requests++;
    const from = /\/revisions\?from=(\d+)/.exec(r.url);
    if (from) asked.from.push(Number(from[1]));
    if (/\/records$/.test(r.url)) asked.manifests += JSON.parse(Buffer.concat(parts)).manifests.length;
  };
  await p.goto(url);
  await p.waitForSelector('input[type="password"]');
  await before();
  await field(p, "Unlock passphrase", PASS);
  // The page itself takes the time, to the frame that shows the files.
  await p.evaluate((n) => {
    window.took = new Promise((done) => {
      const from = performance.now();
      (function look() {
        if (document.querySelector('[role="option"]')?.getAttribute("aria-setsize") === String(n)) done(Math.round(performance.now() - from));
        else if ([...document.querySelectorAll("button")].some((b) => b.textContent === "Later")) (([...document.querySelectorAll("button")].find((b) => b.textContent === "Later")).click(), requestAnimationFrame(look));
        else requestAnimationFrame(look);
      })();
    });
  }, files);
  await press(p, "Unlock");
  p.setDefaultTimeout(120_000);
  asked.ms = await p.evaluate(() => window.took);
  p.setDefaultTimeout(30_000);
  rules.seen = () => {};
  return asked;
}
/** Until this browser kept the newest state that the page shows. */
const written = async (p) => {
  const head = await revision(p);
  await until(`revision ${head} in the browser`, async () => (await kept(p)).head >= head);
  await go(p, "Trash");
};
const drop = (p) => p.evaluate(async () => {
  const db = await new Promise((ok) => Object.assign(indexedDB.open("drive-kept"), { onsuccess: (e) => ok(e.target.result) }));
  await new Promise((ok) => (db.transaction("chunks", "readwrite").objectStore("chunks").clear().onsuccess = ok));
  db.close();
});

await steps("kept", {}, async (p) => {
  await newVault(p);
  await letIn(p, "Other device");
  await help(`0 ${COUNT}`, 900_000);
  await look(p);
  await go(p, "Trash");
  await p.click(".nav.vault");
  await until("the files", async () => (await size(p)) === COUNT, 120_000);
  await written(p);
  const store = await kept(p);

  const second = await opening(p, COUNT);
  step(`second unlock with ${COUNT} files: ${JSON.stringify(second)}, ${store.bytes} bytes kept`);
  if (second.manifests || second.from.some((n) => n < 2)) throw new Error("the second unlock asked for old records");
  if (process.env.FILES) for (let i = 0; i < 3; i++) step(`kept: ${(await opening(p, COUNT)).ms} ms`);

  // Another device adds files while the page is closed.
  await p.goto("about:blank");
  await help(`${COUNT} 3`);
  const third = await opening(p, COUNT + 3);
  if (third.manifests !== 3) throw new Error(`asked for ${third.manifests} manifests instead of the 3 new ones`);
  await written(p);
  step(`an unlock after a change elsewhere asked for that change only: ${JSON.stringify(third)}`);

  // A damaged store, or none, is a normal unlock without a word.
  const whole = async (what, before) => {
    const all = await opening(p, COUNT + 3, { before });
    if (all.manifests < COUNT) throw new Error(`${what}: ${JSON.stringify(all)}`);
    if (await p.$(".banner.security, .toast.bad")) throw new Error(`${what}: the page complains`);
    await written(p);
    step(`${what}: ${JSON.stringify(all)}`);
  };
  const spoil = (how) => p.evaluate(async (how) => {
    const db = await new Promise((ok) => Object.assign(indexedDB.open("drive-kept"), { onsuccess: (e) => ok(e.target.result) }));
    const s = db.transaction("chunks", "readwrite").objectStore("chunks");
    const c = await new Promise((ok) => (s.get(0).onsuccess = (e) => ok(e.target.result)));
    if (how === "flip") c[c.length >> 1] ^= 1;
    await new Promise((ok) => (s.put(how === "flip" ? c : "nonsense", 0).onsuccess = ok));
    db.close();
  }, how);
  await whole("a damaged store", () => spoil("flip"));
  await whole("a store with something else in it", () => spoil("text"));
  await whole("an empty store", () => drop(p));
  if (process.env.FILES) for (let i = 0; i < 3; i++) step(`not kept: ${(await opening(p, COUNT + 3, { before: () => drop(p) })).ms} ms`);
  await written(p);
  if ((await opening(p, COUNT + 3)).manifests) throw new Error("the store was not made again");

  // Two tabs change the vault in turns. The store stays whole.
  const q = await p.browser().newPage();
  await q.goto(url);
  await unlock(q);
  await row(q, "file 00000.txt");
  for (const [page, name] of [[p, "By one"], [q, "By two"], [p, "By one again"], [q, "By two again"]]) {
    await page.bringToFront();
    await newFolder(page, name);
  }
  await Promise.all([newFolder(p, "At once, one"), newFolder(q, "At once, two")]);
  for (const page of [p, q]) {
    await look(page);
    await row(page, "At once, one");
    await row(page, "At once, two");
  }
  await p.bringToFront();
  await written(p);
  await q.close();
  const after = await opening(p, COUNT + 9);
  if (after.manifests) throw new Error(`two tabs spoiled the store: ${JSON.stringify(after)}`);
  step("two tabs wrote in turns and at once, and the next unlock used it");

  // No room is no harm: nobody hears of it, and nothing stays.
  await p.evaluateOnNewDocument(() => {
    const put = IDBObjectStore.prototype.put;
    IDBObjectStore.prototype.put = function (...a) {
      if (this.name === "chunks" && sessionStorage.getItem("full")) throw new DOMException("full", "QuotaExceededError");
      return put.apply(this, a);
    };
  });
  await p.evaluate(() => sessionStorage.setItem("full", "1"));
  await opening(p, COUNT + 9);
  await newFolder(p, "Without room");
  await until("nothing kept", async () => !(await kept(p)).records);
  if (await p.$(".toast.bad")) throw new Error("a lack of room is told as an error");
  await p.evaluate(() => sessionStorage.removeItem("full"));
  await opening(p, COUNT + 10);
  await written(p);
  step("without room nothing is kept and nothing is said, and later it is kept again");

  // Signing out deletes it, and removing the browser does.
  await go(p, "Settings");
  await press(p, "Sign out");
  await see(p, "Private storage for your files");
  if ((await kept(p)).records) throw new Error("it is there after signing out");
  await press(p, "Sign in");
  await unlock(p);
  await written(p);
  await press(p, "Lock");
  await press(p, "I forgot the passphrase");
  if (!(await kept(p)).records) throw new Error("a lock deleted it");
  await field(p, "Type", "First browser");
  await press(p, "Remove this device from the browser");
  await see(p, "This browser forgot its keys.");
  // Longer than the page waits before it keeps something.
  await sleep(1500);
  if ((await kept(p)).records) throw new Error("it is there after the device is gone");
  step("nothing is kept after a sign-out, or after the browser was removed");
});
