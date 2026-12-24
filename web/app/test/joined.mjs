// Two browsers of one vault: what the new one says once, requests of apps
// that do not fit together, a file that both change, and a removed browser.
//
//   node test/joined.mjs <page url> <work folder>

import { askToJoin, browser, button, choose, field, go, gone, home, kept, look, make, menu, newFolder, newVault, PASS, pick, press, problems, relay, revision, row, see, shot, signIn, sleep, step, steps, unlock, until, url } from "./lib.mjs";

const rules = relay(Number(new URL(url).port), process.env.SERVICE);
const MARK = "WEB-PLAINTEXT";
const text = (p, t) => p.evaluate((t) => document.body.innerText.includes(t), t);
const LINE = "Only this browser owns the vault, and a browser can lose its keys.";

await steps("joined", {}, async (p) => {
  await newVault(p, "Laptop");
  // One owner device: a quiet line, which can be put away here.
  await see(p, LINE);
  await shot(p, "j1-one-owner");
  await go(p, "Transfers");
  if (await text(p, LINE)) throw new Error("the line is on every page");
  await home(p);
  await press(p, "Put this line away");
  await gone(p, LINE);
  await p.goto(url);
  await unlock(p);
  await see(p, "This folder is empty");
  if (await text(p, LINE)) throw new Error("the line came back");
  await go(p, "Settings");
  await see(p, "Only this browser owns the vault");
  await shot(p, "j2-settings");
  await press(p, "Add an owner device");
  await see(p, "Only one device owns this vault");
  step("a vault with one owner device says so in Settings and Devices, and in one line that can be put away");

  const other = await browser("desk");
  try {
    const q = other.p;
    await signIn(q);
    // The request comes from an app that computes the code in another way.
    let version = 1;
    rules.of = (r) => (r.method === "GET" && /\/pairings$/.test(r.url) ? { edit: (t) => t.replace(/"codeVersion":\d+/g, `"codeVersion":${version}`) } : null);
    const code = await askToJoin(q, "Desk", "own the vault too");
    await see(p, "The app on that device needs an update");
    if (await text(p, "Enter its code")) throw new Error("a request that cannot be approved takes a code");
    await button(p, "Reject");
    await shot(p, "j3-old-app");
    version = 99;
    await go(p, "Trash");
    await p.goto(url);
    await unlock(p);
    await go(p, "Devices");
    await see(p, "This page is older than the app on that device");
    await see(p, "Only one device owns this vault");
    await button(p, "Reload this page");
    if (await text(p, "Enter its code")) throw new Error("an older page takes a code");
    await shot(p, "j4-old-page");
    rules.of = () => null;
    await press(p, "Reload this page");
    await unlock(p);
    await go(p, "Devices");
    await press(p, "Enter its code");
    await field(p, "Code on", code);
    await field(p, "Name for the device", "Desk");
    await (await p.waitForSelector('.dialog input[type="checkbox"]')).click();
    await press(p, "Approve");
    await see(p, "Desk owns this vault now, too.");
    const head = await revision(p);
    if (await text(p, "Only this browser owns the vault")) throw new Error("Settings still says that there is one owner");
    step("a request of another version took no code, and the list said which app needs the update");

    // The new browser says once what nobody could check for it.
    await field(q, "Unlock passphrase", PASS);
    await field(q, "Repeat it", PASS);
    await press(q, "Open the vault");
    await see(q, "This device sees the vault for the first time. It trusts the state it received now, and notices older states from here on.");
    await see(q, `That state is revision ${head}.`);
    await shot(q, "j5-first-sight");
    await q.setViewport({ width: 390, height: 844 });
    await shot(q, "j6-first-sight-phone");
    await q.setViewport({ width: 1280, height: 800 });
    await press(q, "OK");
    await gone(q, "for the first time");
    await q.goto(url);
    await unlock(q);
    await see(q, "This folder is empty");
    if (await text(q, "for the first time")) throw new Error("it is said again");
    step("the new browser said once that it sees the vault for the first time, with the revision");

    // Both change one file at the same time.
    make("report.txt", `${MARK} first`);
    await home(p);
    await choose(p, ["report.txt"]);
    await row(p, "report.txt");
    await look(q);
    await row(q, "report.txt");
    const slow = new Set();
    let holds = true;
    let taking = true;
    rules.of = (r) => {
      if (r.method === "PUT" && taking) slow.add(r);
      return slow.has(r) && holds ? { hang: true } : null;
    };
    make("report.txt", `${MARK} from the laptop`);
    await choose(p, ["report.txt"]);
    await press(p, "Add as new version");
    await until("the upload of the laptop", () => slow.size);
    taking = false;
    make("report.txt", `${MARK} from the desk, longer`);
    await choose(q, ["report.txt"]);
    await press(q, "Add as new version");
    await go(q, "Transfers");
    await see(q, "Complete");
    holds = false;
    await see(p, "Another device changed report.txt too. Yours is beside it as report (conflict from Laptop ");
    const mark = '[role="option"][aria-label*="conflict: another device changed the same file"]';
    await p.waitForSelector(`${mark} .mark.conflict`, { visible: true });
    if ((await p.$$('[role="option"]')).length !== 2 || (await p.$$(".mark.conflict")).length !== 1) throw new Error("not one file and one conflict");
    await shot(p, "j7-conflict");
    await go(p, "Transfers");
    await see(p, "Complete: Another device changed this file too. Yours is beside it as report (conflict from Laptop ");
    await shot(p, "j8-conflict-transfers");
    await p.setViewport({ width: 390, height: 844 });
    await shot(p, "j9-conflict-transfers-phone");
    await p.setViewport({ width: 1280, height: 800 });
    await home(p);
    await p.setViewport({ width: 390, height: 844 });
    await p.waitForSelector(mark, { visible: true });
    await shot(p, "j10-conflict-phone");
    await p.setViewport({ width: 1280, height: 800 });
    await press(p, "Show as grid");
    await p.waitForSelector(`${mark} .mark.conflict`, { visible: true });
    await shot(p, "j11-conflict-grid");
    await press(p, "Show as list");
    // The other device marks it as well, until it is renamed.
    await home(q);
    await look(q);
    await q.waitForSelector(`${mark} .mark.conflict`, { visible: true });
    await (await p.$(mark)).click({ count: 2 });
    await see(p, "Two devices changed this file at the same time");
    await shot(p, "j12-conflict-panel");
    await press(p, "Close the preview");
    await menu(p, "Actions", "Rename");
    await field(p, "Name", "report of the laptop.txt");
    await press(p, "Rename");
    await row(p, "report of the laptop.txt");
    await until("the mark goes", async () => !(await p.$(".mark.conflict")));
    await look(q);
    await row(q, "report of the laptop.txt");
    await until("the mark goes there", async () => !(await q.$(".mark.conflict")));
    step("the later of two changes went beside the file, was named and marked on both, and lost the mark with its name");

    // The word of the service alone, without the signed history, takes
    // nothing from a browser.
    await until("the state that the desk keeps", async () => (await kept(q)).records);
    await newFolder(p, "Later");
    let refused = 0;
    rules.of = (r) =>
      r.method === "GET" && /\/revisions\?/.test(r.url) && !/from=1(&|$)/.test(r.url)
        ? (refused++, { status: 403, body: JSON.stringify({ code: "grantDenied", title: "revision 2 removed this device from the vault" }) })
        : null;
    await look(q);
    await until("the refusal", () => refused);
    await sleep(3000);
    if (!(await kept(q)).records || (await text(q, "removed this browser from the vault"))) throw new Error("a refusal without a proof erased the browser");
    rules.of = () => null;
    await look(q);
    await row(q, "report.txt");

    // The first owner removes the other one, whose browser then drops what
    // it kept of the vault.
    await go(p, "Devices");
    await (await p.waitForSelector('::-p-xpath(//li[contains(., "Desk")]//button[normalize-space()="Remove"])')).click();
    await (await p.waitForSelector(".dialog .btn.danger")).click();
    await see(p, "Desk was removed.");
    await look(q);
    await see(q, "An owner device removed this browser from the vault. Its keys and cached data were deleted here.");
    await see(q, "Set up this browser");
    await shot(q, "j13-removed");
    const records = await q.evaluate(async () => {
      const db = await new Promise((ok) => Object.assign(indexedDB.open("drive"), { onsuccess: (e) => ok(e.target.result) }));
      let n = 0;
      for (const s of db.objectStoreNames) n += await new Promise((ok) => (db.transaction(s).objectStore(s).count().onsuccess = (e) => ok(e.target.result)));
      db.close();
      return n;
    });
    if (records || (await kept(q)).records || (await q.evaluate(() => caches.keys())).includes("sealed-previews")) throw new Error("the removed browser kept something");
    await home(p);
    await see(p, LINE);
    problems.length = 0; // The refused requests of the removed browser.
    step("a removed browser deleted its keys and what it kept, and the line about one owner is back");
  } finally {
    await other.b.close();
  }
});
