// Two people and a shared folder, each in a browser of their own: making it,
// its recovery key in the own vault, the invitation, the typed code, the
// notice before a contributor's first upload, a move with its confirmation,
// one unlock for all, and a removal that takes only this folder.

import { browser, choice, choose, codeOf, drop, field, go, home, make, newVault, PASS, pattern, pick, press, row, see, shot, signIn, sleep, step, steps, unlock, until } from "./lib.mjs";

/** The frame of the shared folder; it answers like a page. */
async function folder(p) {
  await p.waitForSelector("iframe.folder:not(.away)");
  // The address of the frame, not its element: a frame starts empty.
  const f = await p.waitForFrame((x) => x.url().includes("shared="));
  await until("the open folder", () => f.evaluate(() => !!document.querySelector(".frame")).catch(() => false), 60000);
  return f;
}
const keys = (p) =>
  p.evaluate(async () => {
    const db = await new Promise((ok) => Object.assign(indexedDB.open("drive"), { onsuccess: (e) => ok(e.target.result) }));
    const all = await new Promise((ok) => (db.transaction("device").objectStore("device").getAllKeys().onsuccess = (e) => ok(e.target.result)));
    db.close();
    return all;
  });
const check = (ok, what) => {
  if (!ok) throw new Error(what);
};

make("own.txt", Buffer.from("WEB-PLAINTEXT own"));
make("plan.txt", Buffer.from("WEB-PLAINTEXT plan"));
make("from-robin.bin", pattern(9 << 20, "WEB-PLAINTEXT-ROBIN"));

await steps("shared-owner", {}, async (p) => {
  await newVault(p, "Desk browser");
  await choose(p, ["own.txt"]);
  await row(p, "own.txt");

  step("a shared folder needs the passphrase once, and the right one");
  await go(p, "Shared");
  await press(p, "New shared folder");
  await field(p, "Name of the folder", "Summer trip");
  await field(p, "Unlock passphrase of this browser", "not the passphrase");
  await press(p, "Make the folder");
  await see(p, "This is not the unlock passphrase");
  await field(p, "Unlock passphrase of this browser", PASS);
  await press(p, "Make the folder");
  let f = await folder(p);
  await see(f, "This folder is empty");
  await see(f, "Back to My files");
  await shot(p, "shared-new");

  step("its recovery key is a file in the own vault");
  await go(f, "People");
  await see(f, "It is in your own vault, in Recovery keys of shared folders");
  await press(f, "Back to My files");
  await home(p);
  await pick(p, "Folder Recovery keys of shared folders");
  await row(p, "Summer trip (");
  await home(p);

  step("an invitation, and a second person with another account");
  await go(p, "Shared");
  await press(p, "Shared folder Summer trip");
  f = await folder(p);
  await press(f, "Invite a person");
  await field(f, "Name of the person", "Robin");
  await press(f, "Make the invitation");
  const invitation = await (await f.waitForSelector(".invitation")).evaluate((e) => e.textContent.trim());
  await press(f, "Done");
  await see(f, "Invited; the code works until");

  const two = await browser("shared-robin");
  const r = two.p;
  await r.goto(`${process.env.PROVIDER}/as/robin`);
  await signIn(r);
  await press(r, "Somebody invited me to a shared folder");
  await field(r, "Invitation code", invitation);
  await field(r, "Name of this device", "Robin's laptop");
  await field(r, "Unlock passphrase", "robin robin robin");
  await field(r, "Repeat it", "robin robin robin");
  await press(r, "Ask to join");
  const code = await codeOf(r);
  await shot(r, "shared-asks");

  step("a wrong code lets nobody in");
  await go(f, "Devices");
  await press(f, "Enter its code");
  await see(f, "A device of Robin");
  await field(f, "Code on", "AAAAA AAAAA AAAAA AAAAA");
  await field(f, "Name for the device", "laptop");
  await press(f, "Approve");
  await f.waitForSelector(".dialog .error");
  await field(f, "Code on", code);
  await press(f, "Approve");
  await see(f, "laptop may now open this folder.");

  let g = await folder(r);
  await see(g, "This folder is empty");
  check((await keys(r)).join().match(/^[0-9a-f]{32},ring$/), `the second browser keeps ${await keys(r)}`);

  step("before the first upload the person reads what the recovery covers");
  await choose(g, ["from-robin.bin"]);
  await see(g, "Before you add files here");
  await press(g, "Do not add");
  await sleep(500);
  check(!(await g.evaluate(() => document.body.innerText.includes("from-robin.bin"))), "a file went without the answer");
  await choose(g, ["from-robin.bin"]);
  await press(g, "I understand");
  await row(g, "from-robin.bin");
  await until("the upload", () => g.evaluate(() => !document.querySelector(".tray")));
  await go(g, "People");
  await see(g, "The owner invites and removes people.");
  check(!(await g.evaluate(() => [...document.querySelectorAll("button")].some((b) => /^(Invite|Remove )/.test(b.textContent)))), "a contributor may invite");

  step("the owner sees the file, and moves one there after a confirmation");
  await f.evaluate(() => void dispatchEvent(new Event("online")));
  await home(f);
  await row(f, "from-robin.bin");
  await press(f, "Back to My files");
  await home(p);
  await pick(p, "own.txt", { button: "right" });
  await choice(p, "Move to another vault");
  await press(p, "Continue");
  await see(p, "These people can open the files then: Robin (can change)");
  await see(p, "Earlier versions stay with the source");
  await shot(p, "shared-audience");
  await press(p, "Give them access and move");
  await see(p, "own.txt is in Summer trip now");
  await go(p, "Trash");
  await see(p, "own.txt");
  await g.evaluate(() => void dispatchEvent(new Event("online")));
  await home(g);
  await row(g, "own.txt");

  step("one lock and one unlock for all of them");
  await press(p, "Lock");
  await see(p, "Unlock passphrase");
  check(!(await p.$("iframe.folder")), "a frame outlived the lock");
  await unlock(p);
  await go(p, "Shared");
  await press(p, "Shared folder Summer trip");
  f = await folder(p);
  await row(f, "own.txt");

  step("a move that a reload interrupts goes on, and leaves nothing twice");
  await press(f, "Back to My files");
  await home(p);
  const names = Array.from({ length: 12 }, (_, i) => `day-${String(i + 1).padStart(2, "0")}.txt`);
  await drop(p, Object.fromEntries(names.map((n) => [`Trip/${n}`, `WEB-PLAINTEXT ${n}`])));
  await until("the uploads", async () => (await p.evaluate(() => !document.querySelector(".tray"))) && (await p.$('[aria-label^="Folder Trip"]')));
  await pick(p, "Folder Trip", { button: "right" });
  await choice(p, "Move to another vault");
  await press(p, "Continue");
  await press(p, "Give them access and move");
  await until("a part of the move", () => p.evaluate(() => /Moving Trip to Summer trip: [1-9]\d? of 12 files/.test(document.body.innerText)));
  await p.reload();
  await unlock(p);
  await see(p, "Trip is in Summer trip now");
  await go(p, "Trash");
  await see(p, "Trip");
  await go(p, "Shared");
  await press(p, "Shared folder Summer trip");
  f = await folder(p);
  await home(f);
  await pick(f, "Folder Trip");
  await row(f, names[11]);
  const there = await f.evaluate(() => [...document.querySelectorAll('.content [role="option"]')].map((e) => /day-\d\d.*?\.txt/.exec(e.getAttribute("aria-label"))?.[0]));
  check(there.join() === names.join(), `the folder holds ${there}`);

  step("a new recovery key goes into the own vault, beside the earlier one");
  await go(f, "People");
  await press(f, "New recovery key");
  await f.waitForFunction(() => document.body.innerText.includes("The folder has a new recovery key"), { timeout: 60000 });
  await press(f, "Back to My files");
  await home(p);
  await pick(p, "Folder Recovery keys of shared folders");
  await row(p, "key 2).kit");
  await row(p, "key 1).kit");

  step("a removed person loses this folder's keys, and only those");
  await go(p, "Shared");
  await press(p, "Shared folder Summer trip");
  f = await folder(p);
  await go(f, "People");
  await press(f, "Remove Robin");
  // The row has a button with the same word behind the question.
  await (await f.waitForSelector(".dialog .btn.danger", { visible: true })).click();
  await see(f, "Robin was removed.");
  await g.evaluate(() => void dispatchEvent(new Event("online"))).catch(() => {});
  await until("the keys of the folder are gone", async () => !(await keys(r)).join().match(/[0-9a-f]{32}/));
  await see(r, "Its keys and cached data of that folder were deleted here");
  check((await keys(r)).join() === "ring", "more than the folder went");
  check((await keys(p)).includes("current"), "the owner lost the own keys");
  await two.b.close();
});
