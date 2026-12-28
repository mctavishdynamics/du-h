// The keys and what the page says about files and the service.
//
//   node test/safety.mjs <page url> <work folder>
//
// SERVICE is the address of the service itself, TARGET its storage folder.

import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  choose, downloads, field, go, gone, home, make, newVault, pattern, pick, press, problems, relay, row, says, see, shot, sleep, step,
  steps, unlock, until, url,
} from "./lib.mjs";

const rules = relay(Number(new URL(url).port), process.env.SERVICE);
const MARK = "WEB-PLAINTEXT";

await steps("safety", {}, async (p) => {
  // A browser that does not promise to keep the keys.
  await p.evaluateOnNewDocument(() => {
    window.persistAsked = 0;
    StorageManager.prototype.persisted = async () => false;
    StorageManager.prototype.persist = async () => (window.persistAsked++, false);
  });
  await newVault(p);
  if (!(await p.evaluate(() => window.persistAsked))) throw new Error("the browser was not asked to keep the keys");
  await go(p, "Settings");
  await see(p, "This browser may delete its keys when space is short");
  await shot(p, "50-settings");
  // The only key cannot be removed.
  await press(p, "Remove");
  await see(p, "This browser has the only key");
  if (await p.evaluate(() => document.body.innerText.includes("Remove it"))) throw new Error("the only key can be removed");
  await shot(p, "51-only-key");
  await press(p, "Save and test the kit");
  await press(p, "Save the kit");
  await see(p, "in the downloads of this browser");
  const kit = await until("the kit", () => readdirSync(downloads).find((f) => f.includes("recovery-kit") && !f.endsWith(".part")));
  await press(p, "Continue");
  await (await p.waitForSelector('input[type="file"]')).uploadFile(join(downloads, kit));
  await see(p, "This folder is empty");
  await go(p, "Settings");
  await see(p, "The recovery kit is tested");
  await press(p, "Remove");
  await see(p, "to remove it");
  const removable = () => p.evaluate(() => ![...document.querySelectorAll(".dialog button")].find((b) => b.textContent === "Remove it").disabled);
  if (await removable()) throw new Error("the device can be removed without its name");
  await field(p, "Type", "First browser");
  await until("the button after the name", removable);
  await shot(p, "52-remove");
  await press(p, "Keep it");
  step("the only key stays; with a tested kit, removing asks for the name of the device");

  // Verify now tells a lost connection from damage.
  await home(p);
  make("small.bin", pattern(300_000, MARK));
  await choose(p, ["small.bin"]);
  await pick(p, "small.bin");
  const mark = () => p.evaluate(() => [...document.querySelectorAll(".flags li")].find((l) => l.textContent.startsWith("Verified")).querySelector("path").getAttribute("class"));
  rules.of = (r) => (r.method === "GET" && /\/objects\//.test(r.url) ? { drop: true } : null);
  await press(p, "Verify now");
  await see(p, "The check could not finish");
  if (!/hollow/.test(await mark())) throw new Error(`a lost connection marks the file: ${await mark()}`);
  await shot(p, "53-check-unfinished");
  rules.of = () => null;
  problems.length = 0; // Firefox writes each dropped request to the console.
  await until("the service again", () => p.evaluate(() => !document.body.innerText.includes("unreachable")));
  await press(p, "Verify now");
  await see(p, "matches the digest of its source");
  // The download fills the cache; the check still reads the storage.
  await press(p, "Download");
  await until("the download", () => readdirSync(downloads).includes("small.bin") && statSync(join(downloads, "small.bin")).size === 300_000);
  let damaged = 0;
  const walk = (d) => {
    for (const f of readdirSync(d, { withFileTypes: true })) {
      const path = join(d, f.name);
      if (f.isDirectory()) walk(path);
      else if (statSync(path).size > 300_000 && statSync(path).size < 400_000) {
        const b = readFileSync(path);
        b[150_000] ^= 1;
        writeFileSync(path, b);
        damaged++;
      }
    }
  };
  walk(process.env.TARGET);
  if (!damaged) throw new Error("no stored object was found");
  await press(p, "Verify now");
  await see(p, "small.bin is damaged");
  if (!/failed/.test(await mark())) throw new Error("damage does not show");
  await shot(p, "54-damaged");
  // The page forgot what it checked, so both files are unverified again.
  await p.goto(url);
  await unlock(p);
  make("fine.txt", `${MARK} fine`);
  await choose(p, ["fine.txt"]);
  await row(p, "fine.txt"); // It comes above the other one, which moves.
  await press(p, "Verify all unverified");
  await see(p, "2 files checked, 1 did not verify.");
  await see(p, "small.bin: ");
  await shot(p, "55-all-verified");
  await press(p, "Close");
  await press(p, "Verify all unverified");
  await see(p, "Every file is verified already.");
  step("one run reads every unverified file and names the damaged one");
  // A failed transfer stays until the owner dismisses it.
  await pick(p, "small.bin");
  await press(p, "Download");
  await go(p, "Transfers");
  await says(p, "small.bin", "Failed");
  await says(p, "fine.txt", "Complete");
  await press(p, "Clear finished");
  await until("the cleared list", () => p.evaluate(() => document.querySelectorAll(".job").length === 1));
  await says(p, "small.bin", "Failed");
  await press(p, "Dismiss small.bin");
  await see(p, "No transfers");
  problems.length = 0;
  step("a lost connection is no damage, damage is found in the storage, and a failure stays listed");

  // The service stops answering, and comes back.
  await home(p);
  await row(p, "small.bin");
  rules.of = () => ({ hang: true });
  const from = Date.now();
  await p.evaluate(() => dispatchEvent(new Event("online")));
  await see(p, "The service is slow to answer");
  const slow = Date.now() - from;
  await shot(p, "55-slow");
  await p.waitForFunction(() => document.body.innerText.includes("The service is unreachable"), { timeout: 40000 });
  const off = Date.now() - from;
  if (slow > 5000 || off > 35000) throw new Error(`the page was silent for too long: ${slow}, ${off}`);
  rules.of = () => null;
  await gone(p, "The service is unreachable");
  await gone(p, "The service is slow to answer");
  // A refusal is an answer: the service is there.
  rules.of = () => ({ status: 409 });
  await p.evaluate(() => dispatchEvent(new Event("online")));
  await sleep(2000);
  if (await p.evaluate(() => document.body.innerText.includes("unreachable"))) throw new Error("a refusal shows as unreachable");
  rules.of = () => null;
  problems.length = 0;
  step(`a silent service shows after ${slow} ms and as unreachable after ${off} ms, and both notes go`);

  // The service was updated: the program of this page is gone.
  await p.setCacheEnabled(false);
  rules.of = (r) => (/\/assets\/worker/.test(r.url) ? { status: 404 } : null);
  await press(p, "Lock");
  await see(p, "The app was updated");
  await shot(p, "56-updated");
  rules.of = () => null;
  await press(p, "Reload");
  await unlock(p);
  await row(p, "small.bin");
  problems.length = 0;
  step("a page whose files are gone says so, and Reload brings the new one");
});
