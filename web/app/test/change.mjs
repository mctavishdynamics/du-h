// Changes of many items: names that are taken in a move, the trash as a
// whole, one version, the cleanup, messages, and a finger.
//
//   node test/change.mjs <service url> <work folder>

import { button, choose, drop, go, gone, home, job, make, menu, newVault, pattern, pick, png, press, problems, revision, row, says, see, shot, sleep, step, steps, until } from "./lib.mjs";

const MARK = "WEB-PLAINTEXT";
const listed = (p) => p.$$eval('[role="option"]', (l) => l.map((e) => e.getAttribute("aria-label")));

await steps("change", { "ui.primaryPointerCapabilities": process.env.TOUCH ? 1 : 6 }, async (p) => {
  await newVault(p);
  await drop(p, { "To/one.txt": `${MARK} there`, "one.txt": `${MARK} here`, "two.txt": `${MARK} two`, "three.txt": `${MARK} three` });
  await row(p, "three.txt");
  await row(p, "Folder To");
  await until("the uploads", async () => !(await p.$(".tray")));

  // Two deletes, each with its own Undo.
  await pick(p, "two.txt");
  await p.keyboard.press("Delete");
  await see(p, "two.txt is in the trash.");
  await pick(p, "three.txt");
  await p.keyboard.press("Delete");
  await see(p, "three.txt is in the trash.");
  await shot(p, "70-messages");
  await press(p, "Undo");
  await row(p, "two.txt");
  // The other by keyboard, and the menu of its row then.
  await p.keyboard.down("Control");
  await p.keyboard.press("z");
  await p.keyboard.up("Control");
  await row(p, "three.txt");
  step("two quick deletes were both taken back");
  await pick(p, "two.txt");
  await p.$eval('[role="listbox"]', (l) => (l.focus(), l.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }))));
  await until("the menu", () => p.evaluate(() => !!document.activeElement.closest('[role="menu"]')));
  await p.keyboard.press("Escape");
  await until("no menu", async () => !(await p.evaluate(() => document.querySelector('[role="menu"]')?.checkVisibility())));

  // A move with one taken name asks, and is one revision.
  const start = await revision(p);
  await home(p);
  await pick(p, "one.txt");
  await p.keyboard.down("Control");
  await pick(p, "two.txt");
  await p.keyboard.up("Control");
  await menu(p, "2 selected", "Move to a folder");
  await (await p.waitForSelector('::-p-xpath(//div[contains(@class,"dialog")]//button[@role="radio"][normalize-space()="To"])')).click();
  await press(p, "Move here");
  await see(p, "This name is taken");
  await shot(p, "71-move-question");
  await press(p, "Keep both");
  await see(p, "Moved 2 items.");
  await pick(p, "Folder To", { count: 2 });
  await row(p, "one (2).txt");
  await row(p, "two.txt");
  const moved = (await revision(p)) - start;
  if (moved !== 1) throw new Error(`the move made ${moved} revisions`);
  step("a move with a taken name kept both in one revision");

  // A trashed name that was used again comes back beside the new file.
  await home(p);
  make("again.txt", `${MARK} old`);
  await choose(p, ["again.txt"]);
  await pick(p, "again.txt");
  await p.keyboard.press("Delete");
  await see(p, "again.txt is in the trash.");
  await until("no again.txt", async () => !(await listed(p)).some((x) => x.includes("again.txt")));
  make("again.txt", `${MARK} new`);
  await choose(p, ["again.txt"]);
  await row(p, "again.txt");
  await go(p, "Trash");
  await press(p, "Restore again.txt");
  await see(p, "This name is taken");
  await shot(p, "71-restore-question");
  await press(p, "Keep both");
  await see(p, "The trash is empty");
  await gone(p, "This name is taken");
  await home(p);
  await row(p, "again (2).txt");
  await row(p, "again.txt");
  for (const n of ["again (2).txt", "again.txt"]) {
    await pick(p, n);
    await p.keyboard.press("Delete");
    await until("it is gone", async () => !(await listed(p)).some((x) => x.includes(n)));
  }
  step("a restored item kept both names");

  // Names of one folder of the drop that only look alike come together, in
  // folders and files, and nobody is asked.
  await drop(p, { "Case/Plan.txt": `${MARK} A`, "Case/plan.txt": `${MARK} B`, "Case/Sub/x.txt": `${MARK} x`, "Case/sub/y.txt": `${MARK} y` });
  await pick(p, "Folder Case", { count: 2 });
  for (const n of ["Plan.txt", "plan.txt", "Folder Sub", "Folder sub"]) await row(p, n);
  await until("the uploads", async () => !(await p.$(".arriving")));
  if ((await listed(p)).length !== 4 || (await p.$(".dialog"))) throw new Error(`the folder shows ${await listed(p)}`);
  step("two files and two folders that look alike came together");

  // An item whose folder is gone asks where it goes.
  await pick(p, "Plan.txt");
  await p.keyboard.press("Delete");
  await see(p, "Plan.txt is in the trash.");
  await home(p);
  await pick(p, "Folder Case");
  await p.keyboard.press("Delete");
  await see(p, "Case is in the trash.");
  await go(p, "Trash");
  await press(p, "Restore Plan.txt");
  await see(p, "Its folder is gone");
  await shot(p, "71-folder-gone");
  await press(p, "Choose a folder");
  await (await p.waitForSelector('::-p-xpath(//div[contains(@class,"dialog")]//button[@role="radio"][normalize-space()="To"])')).click();
  await press(p, "Restore here");
  await see(p, "Plan.txt is back.");
  await home(p);
  await pick(p, "Folder To", { count: 2 });
  await pick(p, "Plan.txt");
  await p.keyboard.press("Delete");
  await see(p, "Plan.txt is in the trash.");
  await home(p);
  await pick(p, "Folder To");
  await p.keyboard.press("Delete");
  await see(p, "To is in the trash.");
  await go(p, "Trash");
  await press(p, "Restore Plan.txt");
  await press(p, "Restore to the top of the vault");
  await see(p, "Plan.txt is back.");
  await press(p, "Restore To");
  await see(p, "To is back.");
  await home(p);
  await row(p, "Folder To");
  await pick(p, "Plan.txt");
  await p.keyboard.press("Delete");
  await see(p, "Plan.txt is in the trash.");
  await go(p, "Trash");
  await press(p, "Empty trash");
  await (await p.waitForSelector(".dialog .btn.danger")).click();
  await see(p, "The trash is empty");
  step("an item whose folder is gone went where the owner said");

  // One old version goes; then the trash as a whole.
  await home(p);
  make("video.bin", pattern(300_000, MARK));
  await choose(p, ["video.bin"]);
  await row(p, "video.bin");
  make("video.bin", pattern(200_000, MARK));
  await choose(p, ["video.bin"]);
  await press(p, "Add as new version");
  await until("two versions", async () => {
    await pick(p, "video.bin", { count: 2 });
    return p.evaluate(() => document.querySelector(".panel")?.innerText.includes("2 versions"));
  });
  await press(p, "2 versions");
  await until("the old version", () => p.$('[aria-label^="Delete the version of revision"]'));
  await p.click('[aria-label^="Delete the version of revision"]');
  await see(p, "Delete this version for good?");
  await shot(p, "72-version");
  await press(p, "Delete for good");
  await see(p, "deleted for good");
  await press(p, "Close");
  await press(p, "Close the preview");
  await pick(p, "Folder To");
  await p.keyboard.press("Delete");
  await pick(p, "three.txt");
  await p.keyboard.press("Delete");
  await pick(p, "video.bin");
  await p.keyboard.press("Delete");
  await see(p, "This folder is empty");
  await go(p, "Trash");
  await until("three items", () => p.$$eval('input[aria-label^="Select "]', (l) => l.length === 3));
  await sleep(1500);
  const full = await revision(p);
  await go(p, "Trash");
  await p.waitForSelector('input[aria-label="Select three.txt"]');
  await p.click('input[aria-label="Select three.txt"]');
  await shot(p, "73-trash");
  await p.click('input[aria-label="Select three.txt"]');
  await press(p, "Empty trash");
  await see(p, "This removes 3 items");
  await shot(p, "74-empty-trash");
  await (await p.waitForSelector(".dialog .btn.danger")).click();
  await see(p, "The trash is empty");
  const emptied = (await revision(p)) - full;
  if (emptied !== 1) throw new Error(`emptying the trash made ${emptied} revisions`);

  // What was deleted for good leaves the storage.
  await go(p, "Storage and copies");
  await see(p, "can be freed");
  await shot(p, "75-storage");
  await press(p, "Clean up");
  await see(p, "Not now");
  await shot(p, "76-cleanup");
  await (await p.waitForSelector(".dialog .btn.danger")).click();
  await see(p, "Planned deletions");
  await see(p, "Nothing to free");
  await shot(p, "77-planned");
  // It is at the end of the page, which still grows while the sizes come.
  const place = async () => (await button(p, "Cancel")).evaluate((b) => (b.scrollIntoView({ block: "center" }), b.getBoundingClientRect().top));
  await until("the page rests", async () => {
    const top = await place();
    await sleep(500);
    return (await place()) === top;
  });
  await press(p, "Cancel");
  await see(p, "can be freed");
  // The plans and the sizes are read one by one.
  await until("no section without plans", () => p.evaluate(() => !document.body.innerText.includes("Planned deletions")));
  step("one version, the whole trash and the storage behind it were freed, each with one question");

  // Many files on their way show in their folder, and are few revisions.
  await home(p);
  await go(p, "Transfers");
  await p.select("select", "1048576");
  await home(p);
  make("slow.bin", pattern(20 << 20, MARK));
  await choose(p, ["slow.bin"]);
  await until("a percentage in the folder", () => p.evaluate(() => /\d+%/.test(document.querySelector(".arriving")?.innerText ?? "")));
  await shot(p, "78-arriving");
  await p.setViewport({ width: 390, height: 800 });
  await sleep(200);
  await shot(p, "79-arriving-narrow");
  await p.setViewport({ width: 1280, height: 800 });
  await go(p, "Transfers");
  await p.select("select", "0");
  await says(p, "slow.bin", "Complete", 60000);
  const from = await revision(p);
  await home(p);
  await drop(p, Object.fromEntries(Array.from({ length: 100 }, (_, i) => [`small-${i}.txt`, `${MARK} ${i}`])));
  await until("all small files", () => p.evaluate(() => document.querySelector('[role="option"]')?.getAttribute("aria-setsize") === "101" && !document.querySelector(".arriving")), 120000);
  const many = (await revision(p)) - from;
  // They go together by time, so a slow computer makes some more.
  if (many > 25) throw new Error(`100 small files made ${many} revisions`);
  step(`100 small files were ${many} revisions`);

  // Three thousand at once: the list of transfers opens at once and is short.
  await home(p);
  await drop(p, Object.fromEntries(Array.from({ length: 3000 }, (_, i) => [`many-${i}.txt`, `${MARK} many ${i}`])));
  await until("three thousand transfers", () => p.evaluate(() => /[0-9]{4} active/.test(document.querySelector(".sidebar").innerText)), 60000);
  const list = await p.evaluate(async () => {
    const from = performance.now();
    [...document.querySelectorAll(".nav")].find((n) => n.innerText.startsWith("Transfers")).click();
    while (!document.querySelector(".job")) await new Promise((r) => requestAnimationFrame(r));
    document.body.getBoundingClientRect();
    return { ms: performance.now() - from, elements: document.querySelectorAll("*").length };
  });
  if (list.ms > 1000 || list.elements > 6000) throw new Error(`the transfers took ${JSON.stringify(list)}`);
  await see(p, "Show 100 more of");
  await shot(p, "79-many-transfers");
  step(`3000 transfers opened in ${Math.round(list.ms)} ms with ${list.elements} elements`);

  // The tree above loses a folder while the pointer is on an entry below it.
  await home(p);
  await drop(p, { "Goes/in.txt": `${MARK} in` });
  await row(p, "Folder Goes");
  const inTree = () => p.$$eval(".tree button.nav", (l) => l.map((e) => e.title));
  await until("the folder in the tree", async () => (await inTree()).includes("Goes"));
  await pick(p, "Folder Goes");
  const trash = await p.waitForSelector('.sidebar button[aria-label="Trash"]');
  await trash.hover();
  const top = () => trash.evaluate((e) => e.getBoundingClientRect().y);
  const before = await top();
  await p.keyboard.press("Delete");
  await until("the tree without it", async () => !(await inTree()).includes("Goes"));
  if ((await top()) !== before) throw new Error("Trash moved away under the pointer");
  await p.mouse.move(700, 400);
  await until("the tree gives its place back", async () => (await top()) < before);
  step("an entry of the sidebar stays under the pointer");
});
