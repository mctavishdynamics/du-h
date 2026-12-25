// The service lost a revision that only a second device saw. That device
// warns; the device with full access takes its line and decides.
//
//   node test/warns.mjs <page url> <work folder>
//
// The caller takes the newest revision away from the service.

import { askToJoin, browser, field, giveUp, go, gone, help, home, newFolder, newVault, PASS, press, problems, row, see, shot, signIn, step, steps, url } from "./lib.mjs";

await steps("warns", {}, async (p) => {
  await newVault(p);
  await newFolder(p, "Kept");
  const second = await browser("saw-more");
  try {
    const q = second.p;
    await signIn(q);
    const code = await askToJoin(q, "Tablet");
    await go(p, "Devices");
    await press(p, "Enter its code");
    await field(p, "Code on", code);
    await field(p, "Name for the device", "Tablet");
    // With limited access it can warn and not decide.
    await (await p.waitForSelector('.dialog input[type="checkbox"]')).click();
    await press(p, "Approve");
    await field(q, "Unlock passphrase", PASS);
    // Closing the tab now would lose the only copy of its keys.
    if (!(await q.evaluate(() => !dispatchEvent(new Event("beforeunload", { cancelable: true }))))) throw new Error("the tab closes without a question while it holds the only keys");
    await field(q, "Repeat it", PASS);
    await press(q, "Open the vault");
    await row(q, "Folder Kept");
    if (await q.evaluate(() => !dispatchEvent(new Event("beforeunload", { cancelable: true })))) throw new Error("the open vault keeps the tab");
    // The first browser is closed while the tablet goes on.
    await p.goto("about:blank");
    await newFolder(q, "Seen by one");
    await help("lose");
    await q.evaluate(() => void dispatchEvent(new Event("online")));
    await see(q, "The history of this vault lost its end");
    await see(q, "Only a device with full access decides.");
    const line = await q.$eval(".command code", (e) => e.textContent);
    await shot(q, "w1-warns");

    await p.goto(url);
    await field(p, "Unlock passphrase", PASS);
    await press(p, "Unlock");
    await press(p, "Later");
    await row(p, "Folder Kept");
    await go(p, "Settings");
    await press(p, "Decide");
    await field(p, "The end that the other device shows", "12 abc");
    await press(p, "Continue");
    await see(p, "Paste the revision and the whole digest.");
    await field(p, "The end that the other device shows", line);
    await shot(p, "w2-paste");
    await press(p, "Continue");
    await giveUp(p);
    await see(p, "Unlock it to go on.");
    await field(p, "Unlock passphrase", PASS);
    await press(p, "Unlock");
    await press(p, "Later");
    await newFolder(p, "After it");

    await press(q, "Look again");
    await row(q, "Folder After it");
    await row(q, "Folder Kept");
    if (await q.$('[role="option"][aria-label*="Seen by one"]')) throw new Error("what was given up shows");
    await gone(q, "Security warning");
    await newFolder(q, "From the tablet");
    await home(p);
    problems.length = 0; // The service was away in between.
    step("the owner decided with the line of the other device, and both went on");
  } finally {
    await second.b.close();
  }
});
