// The recovery kit after setup, the space of the vault, and uploads whose
// folder goes away.
//
//   node test/kit.mjs <page url> <work folder>
//
// SERVICE is the address of the service itself, whose quota is 8 MB.

import { readdirSync } from "node:fs";
import { join } from "node:path";
import { browser, call, choose, downloads, field, go, gone, home, job, make, mark, newVault, PASS, pattern, pick, png, press, relay, row, says, see, shot, signIn, step, steps, unlock, until, url } from "./lib.mjs";

const rules = relay(Number(new URL(url).port), process.env.SERVICE);
const MARK = "WEB-PLAINTEXT";
const saved = (part) => until(`the file ${part}`, () => readdirSync(downloads).find((f) => f.includes(part) && !f.endsWith(".part")));
const give = async (p, file, within = ".standing") => {
  await gone(p, "Restoring a test file");
  await (await p.waitForSelector(`${within} input[type="file"]`)).uploadFile(join(downloads, file));
};

await steps("kit", {}, async (p) => {
  await newVault(p);
  const READER = Buffer.from("the reader");
  const offered = (r) =>
    r.url.startsWith("/download/") ? { status: 200, body: READER } : null;
  rules.of = offered;
  // Setup ended without a kit: a saved one is tested, and then lost.
  await go(p, "Settings");
  await press(p, "Save the kit");
  await see(p, "Save the recovery kit");
  await press(p, "Save the kit");
  const old = await saved("recovery-kit");
  await p.waitForSelector('a[href="/download/recovery-reader.zip"]', { visible: true });
  await p.waitForSelector('a[href="/download/recovery-reader.zip.sha256"]', { visible: true });
  await shot(p, "k0-kit-saved");
  await press(p, "Continue");
  await give(p, old, ".card");
  await see(p, "The kit opens this vault. Storage was not read independently yet.");
  await see(p, "This folder is empty");
  // Nothing moves under the pointer when the answers of the core arrive.
  await p.evaluate(() => {
    window.places = new Set();
    (function look() {
      const b = [...document.querySelectorAll("button")].find((x) => x.textContent === "Change the passphrase");
      if (b) window.places.add(Math.round(b.getBoundingClientRect().top / 8));
      requestAnimationFrame(look);
    })();
  });
  await go(p, "Settings");
  await see(p, "The recovery kit is tested");
  await shot(p, "k10-tested");
  // A browser reads through the service, and never says more than that.
  await see(p, "The kit opens this vault. Storage was not read independently yet.");
  if (await p.evaluate(() => /recovery is ready/i.test(document.body.innerText))) throw new Error("a browser says that recovery is ready");
  await p.waitForSelector('[aria-label="Recovery"] a[href="/download/recovery-reader.zip"]', { visible: true });
  await see(p, `service ${process.env.SERVICE_COMMIT === "unknown" ? "without a build name" : process.env.SERVICE_COMMIT.slice(0, 12)}`);
  if ((await p.evaluate(() => window.places.size)) !== 1) throw new Error(`the settings move: ${await p.evaluate(() => [...window.places])}`);
  await press(p, "Replace");
  await shot(p, "k1-replace");
  await press(p, "Save the new kit");
  await see(p, "The new kit was not opened yet");
  const fresh = await saved("-key-");
  await shot(p, "k2-not-opened");
  // A reload loses nothing, and the old file is not taken for the new one.
  await p.goto(url);
  await unlock(p);
  await go(p, "Settings");
  await see(p, "The new kit was not opened yet");
  await give(p, old);
  await p.waitForSelector('[aria-label="Recovery"] [role="alert"]');
  await give(p, fresh);
  await see(p, "The new kit opens everything");
  await see(p, "The recovery kit is tested");
  await give(p, fresh);
  await see(p, "This file passed the test.");
  await give(p, old);
  await p.waitForSelector('[aria-label="Recovery"] [role="alert"]');
  await shot(p, "k3-replaced");
  step("a lost kit was replaced; a reload between did no harm, and the old file no longer counts");

  // One more is begun and given up.
  await press(p, "Replace");
  await press(p, "Save the new kit");
  await press(p, "Give it up");
  await see(p, "The vault keeps its present kit");
  await give(p, fresh);
  await see(p, "This file passed the test.");
  step("a new kit that nobody opened was given up");

  // What does not fit is said before anything is sent.
  await go(p, "Storage and copies");
  await see(p, "of 7.6 MiB used");
  await see(p, "Database backup:");
  await home(p);
  make("big.bin", pattern(9_000_000, MARK));
  make("fits.bin", pattern(6_500_000, MARK));
  let sent = 0;
  rules.of = (r) => ((sent += r.method === "PUT" ? 1 : 0), null);
  await choose(p, ["big.bin"]);
  await see(p, "Nothing was uploaded: big.bin needs 8.6 MiB, and the vault has");
  if (sent || (await job(p, "big.bin"))) throw new Error("a file that does not fit was sent");
  await shot(p, "k4-too-much");
  await press(p, "Close the message");
  await choose(p, ["fits.bin"]);
  await row(p, "fits.bin");
  await see(p, "% of the space used");
  await go(p, "Storage and copies");
  await shot(p, "k5-space");
  step("a file larger than the free space was refused before it was sent");

  // The folder of an upload goes to the trash while the file is on its way.
  await home(p);
  await press(p, "New folder");
  await call(p, "Holiday");
  await pick(p, "Folder Holiday");
  await see(p, "This folder is empty");
  let held = true;
  rules.of = (r) => (r.method === "PUT" && held ? { hang: true } : null);
  make("late.bin", pattern(200_000, MARK));
  await choose(p, ["late.bin"]);
  await go(p, "Transfers");
  await until("the upload", () => job(p, "late.bin"));
  // Lock says what would wait.
  await press(p, "Lock");
  await see(p, "One transfer is not finished");
  if (!(await p.$eval(".dialog", (e) => e.innerText.includes("late.bin")))) throw new Error("the lock does not name the transfer");
  await press(p, "Keep working");
  await home(p);
  await mark(p, "Folder Holiday");
  await p.keyboard.press("Delete");
  await until("the folder in the trash", async () => !(await p.$('.content [role="option"][aria-label*="Folder Holiday"]')));
  // The list shows the change before it is saved.
  await go(p, "Trash");
  await see(p, "Holiday");
  // The button stays the same one while what it says changes, so no press is lost.
  const moving = await p.waitForSelector('nav[aria-label="Vault"] button[aria-label="Transfers, 1 active"]');
  held = false;
  await p.waitForSelector('nav[aria-label="Vault"] button[aria-label="Transfers, 1 needs you"]');
  if (!(await moving.evaluate((e) => e.isConnected && e.getAttribute("aria-label") === "Transfers, 1 needs you"))) throw new Error("the button for the transfers was replaced");
  await go(p, "Transfers");
  await says(p, "late.bin", "Needs you: Its folder is no longer there");
  await shot(p, "k6-no-folder");
  await press(p, "Choose a folder");
  await press(p, "Upload here");
  await says(p, "late.bin", "Complete");
  await home(p);
  await row(p, "late.bin");
  step("an upload whose folder went to the trash took another one");

  // The previews that this browser keeps are cleared by hand.
  make("photo.png", png(400, 300, [30, 120, 200]));
  await choose(p, ["photo.png"]);
  await p.waitForSelector('.tile .pic img');
  const kept = () => p.evaluate(async () => ((await caches.has("sealed-previews")) ? (await (await caches.open("sealed-previews")).keys()).length : 0));
  await until("a kept preview", kept);
  await go(p, "Settings");
  await press(p, "Clear cached previews");
  await see(p, "The cached previews are cleared.");
  if (await kept()) throw new Error("previews stayed");
  await gone(p, "Clear cached previews");
  if (await p.evaluate(() => /witness/i.test(document.body.innerText))) throw new Error("Settings speaks of a witness that nobody pinned");
  await shot(p, "k7-settings");
  // The page that asks the storage again still keeps new ones.
  step("the cached previews were cleared");

  // Somebody has the kit and nothing else.
  const id = await p.evaluate(() => /Vault\s+([0-9a-f]{32})/.exec(document.querySelector(".facts").innerText)[1]);
  const other = await browser("kit-only");
  try {
    const q = other.p;
    rules.of = offered;
    await signIn(q);
    await press(q, "I have only my recovery kit");
    await shot(q, "k8-kit-only");
    make("not-a-kit.txt", "nothing");
    await (await q.waitForSelector('input[type="file"]')).uploadFile(join(downloads, "..", "files", "not-a-kit.txt"));
    await q.waitForSelector('[role="alert"]');
    await (await q.waitForSelector('input[type="file"]')).uploadFile(join(downloads, fresh));
    await see(q, "The kit is good");
    await see(q, id);
    await see(q, `--key-file ${fresh}`);
    await q.waitForSelector('a[href="/download/recovery-reader.zip"]', { visible: true });
    await shot(q, "k9-kit-good");
  } finally {
    await other.b.close();
  }
  // The same page is there for a forgotten passphrase.
  rules.of = () => null;
  // A wrong present passphrase changes nothing: the old one still unlocks.
  await press(p, "Change the passphrase");
  await field(p, "Present passphrase", "not the present one");
  await field(p, "New passphrase", "another good passphrase");
  await field(p, "Repeat it", "another good passphrase");
  await press(p, "Change it");
  await see(p, "This is not the present passphrase.");
  await press(p, "Cancel");
  await press(p, "Lock");
  await press(p, "I forgot the passphrase");
  await press(p, "I have only my recovery kit");
  await see(p, "Choose the kit");
  await press(p, "Back");
  await field(p, "Unlock passphrase", PASS);
  await press(p, "Unlock");
  await row(p, "late.bin");
  step("a person with the kit alone learned the vault and the command");
});
