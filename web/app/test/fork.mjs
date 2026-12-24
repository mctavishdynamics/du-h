// The history has two ends: two devices went on without each other.
//
//   node test/fork.mjs <page url> <work folder>
//
// The caller is the other device, and gives each of the two a service.

import { field, giveUp, gone, help, home, letIn, look, newFolder, newVault, PASS, press, problems, row, see, shot, step, steps, url } from "./lib.mjs";

await steps("fork", {}, async (p) => {
  await newVault(p);
  await newFolder(p, "Before");
  await letIn(p, "Desk");
  await home(p);
  await help("backup");
  await look(p);
  await newFolder(p, "Made here");
  await help("split");
  await look(p);
  await see(p, "The history of this vault splits");
  if (await p.$(".frame")) throw new Error("the vault shows while its history has two ends");
  await see(p, "Made here");
  await see(p, "Made there");
  await see(p, "Verified this one last");
  await see(p, "Desk");
  await see(p, "First browser");
  await shot(p, "f1-fork");
  const ends = await p.$$(".end");
  if (ends.length !== 2) throw new Error(`${ends.length} ends show`);
  for (const e of ends) {
    if (!(await e.evaluate((x) => x.innerText.includes("Made here")))) continue;
    await (await e.$("button")).click();
  }
  await see(p, "It cannot be taken back.");
  await shot(p, "f2-confirm");
  await giveUp(p);
  await see(p, "Unlock it to go on.");
  await field(p, "Unlock passphrase", PASS);
  await press(p, "Unlock");
  await press(p, "Later");
  await row(p, "Folder Made here");
  await row(p, "Folder Before");
  if (await p.$('[role="option"][aria-label*="Made there"]')) throw new Error("both ends show");
  await gone(p, "Security warning");
  await newFolder(p, "After it");
  // A reload opens the vault as any other.
  await p.goto(url);
  await field(p, "Unlock passphrase", PASS);
  await press(p, "Unlock");
  await press(p, "Later");
  await row(p, "Folder After it");
  problems.length = 0; // The service was away in between.
  step("the owner saw what each end holds, kept one, and went on");
});
