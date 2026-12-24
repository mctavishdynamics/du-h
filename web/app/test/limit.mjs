// The limit for earlier versions: what would go shows first, nothing goes
// before the confirmation, and a tab that closes in between loses nothing.
//
//   node test/limit.mjs <service url> <work folder>

import { button, choose, field, go, gone, home, make, newVault, PASS, pattern, pick, press, row, see, shot, sleep, step, steps, until, url } from "./lib.mjs";

const MARK = "WEB-PLAINTEXT";
const ways = (p, name) => p.waitForSelector(`::-p-xpath(//label[.//input[@type="radio"] and contains(., ${JSON.stringify(name)})])`, { visible: true }).then((l) => l.click());
const versions = async (p, count = 3) => {
  await home(p);
  await pick(p, "plan.txt", { count: 2 });
  await until("the panel", () => p.evaluate((n) => document.querySelector(".panel")?.innerText.includes(`${n} versions`), count));
  await press(p, `${count} versions`);
  await see(p, "Making an older version current");
  const l = await p.$$eval(".dialog li", (x) => x.map((e) => e.innerText));
  await press(p, "Close");
  await press(p, "Close the preview");
  return l;
};
await steps("limit", {}, async (p) => {
  await newVault(p);
  for (const n of [1, 2, 3]) {
    make("plan.txt", pattern(1000 * n, MARK));
    await choose(p, ["plan.txt"]);
    if (n > 1) await press(p, "Add as new version");
    await until(`version ${n}`, async () => (await (await row(p, "plan.txt")).evaluate((e) => e.getAttribute("aria-label"))).includes(["", "1000 B", "2.0 KiB", "2.9 KiB"][n]));
    await until("the uploads", async () => !(await p.$(".tray")));
  }
  await go(p, "Storage and copies");
  await see(p, "Every version stays until you delete it");
  await press(p, "Change the limit");
  await ways(p, "The newest versions of each file");
  await field(p, "Versions of each file", "0");
  await p.evaluate(() => document.querySelector(".dialog form").noValidate = true);
  await press(p, "Show what goes");
  await see(p, "Give a whole number from 1 to 100000.");
  await field(p, "Versions of each file", "2");
  await press(p, "Show what goes");
  await see(p, "Delete 1 earlier version for good?");
  await see(p, "/plan.txt");
  await see(p, "It leaves each version at least 30 days after it was replaced.");
  await shot(p, "v1-preview");
  await press(p, "Not now");
  await see(p, "Every version stays until you delete it");
  if ((await versions(p)).some((l) => l.includes("deleted for good"))) throw new Error("a look deleted a version");

  // The tab closes after the rule is set and before it is confirmed.
  await go(p, "Storage and copies");
  await press(p, "Change the limit");
  await ways(p, "The newest versions of each file");
  await field(p, "Versions of each file", "2");
  await press(p, "Show what goes");
  await see(p, "Delete 1 earlier version for good?");
  await p.evaluate(() => {
    const real = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function (m, ...rest) {
      if (m?.req?.op === "confirmVersionLimit") return void (window.held = true);
      return real.call(this, m, ...rest);
    };
  });
  await press(p, "Set the limit and delete");
  await until("the confirmation on its way", () => p.evaluate(() => window.held));
  if (await p.$(".toast")) throw new Error("the page says that it is done");
  await sleep(300);
  await p.goto(url);
  await field(p, "Unlock passphrase", PASS);
  await press(p, "Unlock");
  await press(p, "Later");
  if ((await versions(p)).some((l) => l.includes("deleted for good"))) throw new Error("a version went without the confirmation");
  await go(p, "Storage and copies");
  await see(p, "The limit for earlier versions waits for you");
  await shot(p, "v2-waits");
  await press(p, "Look and confirm");
  await see(p, "Delete 1 earlier version for good?");
  await press(p, "Set the limit and delete");
  await see(p, "The limit is set, and 1 earlier version is deleted for good.");
  await gone(p, "waits for you");
  await see(p, "The newest 2 versions of each file stay");
  await shot(p, "v3-set");
  const after = await versions(p, 2);
  if (after.filter((l) => l.includes("deleted for good")).length !== 1 || !after.at(-1).includes("deleted for good") || !after[0].includes("Current")) throw new Error(`the wrong versions: ${after}`);
  step("a limit showed what goes, waited through a reload, and took only the oldest version");

  await go(p, "Storage and copies");
  await press(p, "Change the limit");
  await ways(p, "All versions");
  await press(p, "Keep all");
  await see(p, "Every version stays until you delete it");
  await button(p, "Clean up");
  step("the limit was taken away again, and the storage of the version can be freed");
});
