// What the service took and still stores is never called saved: a new vault,
// a change, and an upload. And nothing is called saved before this browser
// has written down its newest revision.
//
//   node test/pending.mjs <page url> <work folder>
//
// The caller holds the recovery storage and lets it go.

import { agree, choose, field, go, help, home, job, look, make, newFolder, PASS, pattern, pick, press, row, says, see, shot, signIn, sleep, step, steps, unlock, until, url } from "./lib.mjs";

const MARK = "WEB-PLAINTEXT";
const text = (p, t) => p.evaluate((t) => document.body.innerText.includes(t), t);
/** The page says it once it has waited for a while. */
const late = (p, t) => until(t, () => text(p, t), 60_000);
const rows = (p, name) => p.$$eval('[role="option"]', (l, n) => l.filter((x) => x.getAttribute("aria-label").includes(n)).length, name);

await steps("pending", {}, async (p) => {
  await signIn(p);
  await press(p, "Create a new vault");
  await agree(p);
  await press(p, "Continue");
  await field(p, "Unlock passphrase", PASS);
  await field(p, "Repeat it", PASS);
  await help("hold");
  await press(p, "Create the vault");
  await late(p, "its keys are safe in this browser");
  if (await text(p, "Save the recovery kit")) throw new Error("the setup went on before the vault was stored");
  await shot(p, "n1-new-vault");
  await help("go");
  await see(p, "Save the recovery kit");
  await press(p, "Later");
  await see(p, "This folder is empty");
  await until("the name of the vault", () => p.evaluate(() => document.querySelector(".nav.vault").textContent.includes("My files")));
  step("a new vault waited until it was stored, and kept its keys meanwhile");

  await newFolder(p, "One");
  await help("hold");
  await press(p, "New folder");
  await field(p, "Name", "Two");
  await press(p, "Create");
  await late(p, "The service has your last change and is still storing it.");
  if (!(await p.$(".saving"))) throw new Error("the folder shows as saved");
  // The page reads the vault again meanwhile, and knows the folder then.
  await look(p);
  await sleep(2000);
  if (!(await p.$(".saving")) || (await rows(p, "Folder Two")) !== 1) throw new Error("the folder shows as saved after another look");
  await shot(p, "n2-storing");
  // Another change waits for the first one.
  await press(p, "New folder");
  await field(p, "Name", "Three");
  await press(p, "Create");
  await sleep(1000);
  await help("go");
  await until("both saved", async () => !(await p.$(".saving")) && (await rows(p, "Folder Three")) === 1 && (await rows(p, "Folder Two")) === 1);
  if (await p.$(".toast.bad")) throw new Error("a change that was only slow is told as an error");
  if (await text(p, "still storing it")) throw new Error("the banner stays");
  step("a folder was saved once the storage had it, and the next one after it");

  make("slow.bin", pattern(100_000, MARK));
  await help("hold");
  await choose(p, ["slow.bin"]);
  await go(p, "Transfers");
  await says(p, "slow.bin", "Publishing: The service has the file", 60_000);
  // Its marks claim nothing before the vault has it.
  const marks = () => p.evaluate(() => document.querySelector('.job .strip')?.getAttribute("aria-label") ?? "");
  if (!(await marks()).startsWith("Stored pending, Catalog committed pending")) throw new Error(`the marks of a waiting upload: ${await marks()}`);
  await shot(p, "n3-upload");
  await help("go");
  await says(p, "slow.bin", "Complete");
  await until("the marks of the file", async () => (await marks()).startsWith("Stored filled, Catalog committed filled"));
  await shot(p, "n3-stored");
  await home(p);
  if ((await rows(p, "slow.bin")) !== 1) throw new Error("the file is not there once");
  step("an upload was complete once the storage had its revision");

  // The storage of the browser hangs: the change is in the vault, and this
  // browser would not notice yet if it got lost.
  await p.evaluate(() => {
    const open = IDBFactory.prototype.open;
    const waits = [];
    window.release = () => ((IDBFactory.prototype.open = open), waits.splice(0).forEach((f) => f()));
    IDBFactory.prototype.open = function (...a) {
      const late = {};
      waits.push(() => {
        const r = open.apply(this, a);
        for (const k of ["onupgradeneeded", "onsuccess", "onerror"]) r[k] = late[k];
        Object.defineProperty(late, "result", { get: () => r.result });
        Object.defineProperty(late, "error", { get: () => r.error });
      });
      return late;
    };
  });
  make("late.bin", pattern(50_000, MARK));
  await choose(p, ["late.bin"]);
  await pick(p, "Folder One");
  await p.keyboard.press("Delete");
  await go(p, "Transfers");
  await says(p, "late.bin", "Publishing");
  await sleep(2500);
  const said = await job(p, "late.bin");
  if (said.text.startsWith("Complete")) throw new Error("complete before the browser wrote down its newest revision");
  if (await text(p, "is in the trash")) throw new Error("in the trash before the browser wrote down its newest revision");
  await p.evaluate(() => window.release());
  await says(p, "late.bin", "Complete");
  await see(p, "One is in the trash.");
  await p.goto(url);
  await unlock(p);
  await row(p, "late.bin");
  step("nothing was called saved before this browser had written down its newest revision");
});
