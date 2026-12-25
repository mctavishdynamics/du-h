// Which devices have full access, and a browser that keeps nothing.
//
//   node test/owners.mjs <page url> <work folder>

import { readdirSync } from "node:fs";
import { join } from "node:path";
import {
  askToJoin, browser, button, choose, codeOf, downloads, field, go, gone, make, newVault, PASS, pattern, png, press, relay, row, see, shot, signIn, step, steps,
  until, url,
} from "./lib.mjs";

relay(Number(new URL(url).port), process.env.SERVICE);
const check = async (p, text) => (await p.waitForSelector(`::-p-xpath(//label[contains(normalize-space(), ${JSON.stringify(text)})]//input)`)).click();
const allow = async (p, code, name) => {
  await go(p, "Devices");
  await press(p, "Enter its code");
  await field(p, "Code on", code);
  if (name) await field(p, "Name for the device", name);
};

await steps("owners", {}, async (p) => {
  await newVault(p, "Laptop");
  await go(p, "Devices");
  await see(p, "Only this browser has full access");
  await see(p, "Join with another device of yours, and give it full access here.");
  await shot(p, "o1-only-owner");
  const second = await browser("second-owner");
  const third = await browser("borrowed");
  try {
    // A device joins with limited access, and asks for all afterwards.
    const q = second.p;
    await signIn(q);
    await allow(p, await askToJoin(q, "Desk"), "Desk");
    if (!(await p.$eval('.dialog input[type="checkbox"]', (e) => e.checked))) throw new Error("full access is not suggested for an own device");
    await see(p, "It can also add and remove devices");
    await shot(p, "o2-approve");
    await check(p, "Full access");
    await see(p, "Limited: it can read, add and change files.");
    await press(p, "Approve");
    await see(p, "Limited access: can read");
    await see(p, "Your other devices can use the files, but they have limited access.");
    await shot(p, "o2-limited");
    await field(q, "Unlock passphrase", PASS);
    await field(q, "Repeat it", PASS);
    await press(q, "Open the vault");
    await go(q, "One device with full access");
    await see(q, "Get full access here too if this browser is yours alone");
    await shot(q, "o2-second");
    await press(q, "Get full access");
    const code = await codeOf(q);
    await shot(q, "o3-ask");
    await see(p, "Desk asks for full access");
    await allow(p, "ZZZZZ ZZZZZ ZZZZZ ZZZZZ");
    if (await p.$('.dialog input[type="checkbox"]')) throw new Error("the request for full access offers less");
    await press(p, "Approve");
    await p.waitForSelector('.dialog [role="alert"]');
    if (await q.evaluate(() => document.body.innerText.includes("has full access now"))) throw new Error("a wrong code gave full access");
    await field(p, "Code on", code);
    await shot(p, "o4-approve-owner");
    await press(p, "Approve");
    await see(q, "This browser has full access now.");
    await gone(p, "Only this browser has full access");
    await gone(q, "Only one device has full access");
    await until("two owners", () => q.evaluate(() => (document.body.innerText.match(/Full access\. Last seen/g) ?? []).length === 2));
    const lines = await p.$$eval("main li", (l) => l.filter((x) => x.innerText.includes("Desk")).length);
    if (lines !== 1) throw new Error(`the device has ${lines} lines`);
    step("a device that was in the vault got full access, after the right code");

    // A computer of somebody else.
    const r = third.p;
    await signIn(r);
    const borrowed = await askToJoin(r, "Library", "Only until I close this tab");
    await shot(r, "o5-temporary");
    await allow(p, borrowed, "Library (temporary)");
    await press(p, "Approve");
    await see(r, "This folder is empty");
    make("photo.png", png(300, 200, [200, 80, 40]));
    make("notes.bin", pattern(100_000, "WEB-PLAINTEXT"));
    await choose(r, ["photo.png", "notes.bin"]);
    await row(r, "notes.bin");
    await r.waitForSelector('[role="option"] img.thumb');
    await go(r, "Settings");
    await see(r, "This browser is temporary");
    await shot(r, "o6-temporary-settings");
    const left = () =>
      r.evaluate(async () => {
        const db = await new Promise((ok) => Object.assign(indexedDB.open("drive"), { onsuccess: (e) => ok(e.target.result) }));
        let n = 0;
        for (const s of db.objectStoreNames) n += await new Promise((ok) => (db.transaction(s).objectStore(s).count().onsuccess = (e) => ok(e.target.result)));
        db.close();
        return { records: n, caches: await caches.keys() };
      });
    const kept = await left();
    if (kept.records || kept.caches.length) throw new Error(`the temporary browser kept ${JSON.stringify(kept)}`);
    await r.reload();
    await see(r, "Set up this browser");
    step("a temporary browser wrote nothing down, and a reload ended it");

    // Both owners replace the kit, and the first of them is overtaken.
    await go(q, "Settings");
    // Nobody tested a kit yet, and an owner that joined does not claim it.
    await see(q, "The recovery kit is not tested");
    await press(q, "Make a kit");
    await press(q, "Save the new kit");
    await see(q, "The new kit was not opened yet");
    const kits = () => readdirSync(downloads).filter((f) => f.includes("-key-") && !f.endsWith(".part"));
    const ours = await until("the kit of the second owner", () => kits()[0]);
    await go(p, "Settings");
    await press(p, "Save the kit");
    await see(p, "Save the recovery kit");
    await press(p, "Save the kit");
    const first = await until("the first kit", () => readdirSync(downloads).find((f) => /recovery-kit-\w+\.txt$/.test(f)));
    await press(p, "Continue");
    await (await p.waitForSelector('.card input[type="file"]')).uploadFile(join(downloads, first));
    await see(p, "The kit opens this vault. Storage was not read independently yet.");
    await go(p, "Settings");
    await press(p, "Replace");
    await press(p, "Save the new kit");
    const counts = await until("the kit of the first owner", () => kits().find((f) => f !== ours));
    await see(p, "The new kit was not opened yet");
    await (await p.waitForSelector('.standing input[type="file"]')).uploadFile(join(downloads, counts));
    await see(p, "The new kit opens everything");
    await q.evaluate(() => void dispatchEvent(new Event("online")));
    await see(q, "Another device with full access made a newer kit");
    await shot(q, "o8-overtaken");
    await press(q, "Forget the one made here");
    await see(q, "Delete the kit file that was made here.");
    await gone(q, "Another device with full access made a newer kit");
    step("a kit that another owner overtook was named and forgotten");

    await go(p, "Devices");
    await press(p, "Send the keys again");
    await see(p, "The keys were sent.");
    await shot(p, "o9-devices");

    // The second owner leaves; the first one takes it off the list.
    await go(q, "Settings");
    await press(q, "Remove");
    await see(q, "A browser cannot take itself off the list");
    await field(q, "Type", "Desk");
    await press(q, "Remove it");
    await see(q, "Also remove Desk in Devices on a device with full access");
    await shot(q, "o7-removed");
    await go(p, "Devices");
    const remove = await p.waitForSelector('::-p-xpath(//li[contains(., "Desk")]//button[normalize-space()="Remove"])');
    await remove.click();
    await (await p.waitForSelector(".dialog .btn.danger")).click();
    await see(p, "Desk was removed.");
    await see(p, "Only this browser has full access");
    await button(p, "Remove");
    step("an owner that left was removed, and the vault has one owner again");
  } finally {
    await second.b.close();
    await third.b.close();
  }
});
