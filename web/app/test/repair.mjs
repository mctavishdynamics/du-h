// A device wrote a revision that nobody can apply. The owner sees the vault
// as it was before, and goes on from there.
//
//   node test/repair.mjs <page url> <work folder>
//
// The caller is that device.

import { button, field, giveUp, go, gone, help, home, letIn, look, newFolder, newVault, PASS, press, pressLike, row, see, shot, step, steps, until, url } from "./lib.mjs";

const warned = (p) => see(p, "Security warning.");
await steps("repair", {}, async (p) => {
  await newVault(p);
  await newFolder(p, "Kept");
  await letIn(p, "Old laptop");
  await home(p);
  await help("nonsense");
  await look(p);
  await warned(p);
  await row(p, "Folder Kept");
  await shot(p, "r1-warned");
  // The same after a reload.
  await p.goto(url);
  await field(p, "Unlock passphrase", PASS);
  await press(p, "Unlock");
  await press(p, "Later");
  await warned(p);
  await row(p, "Folder Kept");
  await press(p, "Show it");
  await see(p, "A change in this vault is not valid");
  await see(p, "Old laptop wrote revision");
  await see(p, "takes no change until you go on from there");
  if (!(await p.$eval(".facts", (e) => e.innerText.includes("Old laptop")))) throw new Error("the page does not say which device is removed");
  await shot(p, "r2-repair");
  await press(p, "Back to the files");
  await row(p, "Folder Kept");
  await press(p, "Show it");
  await pressLike(p, "Go on from revision");
  await see(p, "These devices are removed from the vault with it: Old laptop.");
  await shot(p, "r3-confirm");
  await giveUp(p);
  await see(p, "Unlock it to go on.");
  await field(p, "Unlock passphrase", PASS);
  await press(p, "Unlock");
  await press(p, "Later");
  await row(p, "Folder Kept");
  await gone(p, "Security warning");
  await newFolder(p, "After it");
  await go(p, "Devices");
  await until("the removed device", () => p.evaluate(() => /Removed\s+Old laptop/.test(document.body.innerText)));
  if (await p.evaluate(() => document.body.innerText.includes("Can read"))) throw new Error("the device is still current");
  await button(p, "Lock");
  step("a revision that nobody can apply was shown, explained and left behind, with the device that wrote it");
});
