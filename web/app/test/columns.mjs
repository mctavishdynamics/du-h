// The layout of the files: folders as columns, the tabs at the foot and the
// look into them, names that are typed in place, the dialog that asks for a
// folder, steps that are taken back, and items that are put back.
//
//   node test/columns.mjs <service url> <work folder>

import { readFileSync } from "node:fs";
import { button, call, choose, drop, go, gone, home, into, make, mark, newVault, pick, png, press, row, see, shot, sleep, step, steps, until } from "./lib.mjs";

const MARK = "WEB-PLAINTEXT";
const axe = readFileSync(new URL("../node_modules/axe-core/axe.min.js", import.meta.url), "utf8");
async function audit(p, what) {
  await p.evaluate(`${axe}; void 0`);
  const bad = await p.evaluate(async () => (await axe.run(document, { resultTypes: ["violations"], runOnly: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"],
    rules: { "label-content-name-mismatch": { enabled: false } } })).violations.map((v) => `${v.id}: ${v.nodes.slice(0, 3).map((n) => `${n.html.slice(0, 160)} ${n.failureSummary}`).join(" | ")}`));
  if (bad.length) throw new Error(`${what}:\n${bad.join("\n")}`);
}
const check = (ok, what) => {
  if (!ok) throw new Error(what);
};
const heads = (p) => p.$$eval(".columns .column .title-row b", (l) => l.map((e) => e.textContent));
const here = (p) => p.$eval(".crumbs .here", (e) => e.textContent.trim());
const names = (p) => p.$$eval('.content [role="option"]', (l) => l.map((e) => e.querySelector(".name").textContent.trim()));
const chosen = (p) => p.$$eval('.content [role="option"][aria-selected="true"]', (l) => l.map((e) => e.querySelector(".name").textContent.trim()));
const keys = async (p, ...l) => {
  for (const k of l) await p.keyboard.press(k);
};
/** An item in one of the columns on the way to the open folder. */
const beside = (p, column, name) => p.waitForSelector(`[role="listbox"][aria-label="Folder on the way: ${column}"] [role="option"][aria-label="${name}"]`, { visible: true });

await steps("columns", {}, async (p) => {
  await newVault(p);
  await drop(p, { "Work/Plans/one.txt": `${MARK} 1`, "Work/Plans/two.txt": `${MARK} 2`, "Work/Bills/": "", "Work/read.txt": `${MARK} r`, "Photos/Winter/": "" });
  await row(p, "Folder Work");
  await until("the uploads", async () => !(await p.$(".tray")));

  // One click opens a folder, and each folder above it keeps its column.
  await pick(p, "Folder Work");
  await row(p, "Folder Plans");
  check((await heads(p)).join() === "My files", `the columns: ${await heads(p)}`);
  await pick(p, "Folder Plans");
  await row(p, "one.txt");
  check((await heads(p)).join() === "My files,Work", `the columns: ${await heads(p)}`);
  await (await beside(p, "Work", "Folder Bills")).click();
  await until("the folder beside it", async () => (await here(p)) === "Bills");
  check((await heads(p)).join() === "My files,Work", "a column went away");
  await (await beside(p, "Work", "read.txt")).click();
  await until("the file of the column above", async () => (await here(p)) === "Work" && (await chosen(p)).join() === "read.txt");
  await shot(p, "95-columns");
  step("a click opens a folder, and the columns beside it lead to its neighbours");

  // The keyboard goes through the columns.
  await home(p);
  await row(p, "Folder Work");
  await p.focus('.content [role="listbox"]');
  await keys(p, "End", "ArrowRight");
  await until("the folder by key", async () => (await here(p)) === "Work");
  await row(p, "Folder Bills");
  await p.focus('.content [role="listbox"]');
  await keys(p, "ArrowLeft");
  await until("the folder above by key", async () => (await here(p)) === "My files" && (await chosen(p)).join() === "Work");
  step("the arrow keys go into a folder and back to it");

  // The two halves share the height as the owner likes it.
  const split = await p.waitForSelector('[role="separator"]');
  const high = () => p.$eval(".columns", (e) => e.offsetHeight);
  const before = await high();
  await split.focus();
  await keys(p, "ArrowUp", "ArrowUp");
  check((await high()) > before, "the line between the halves does not move by key");
  const line = await split.boundingBox();
  await p.mouse.move(line.x + line.width / 2, line.y + line.height / 2);
  await p.mouse.down();
  await p.mouse.move(line.x + line.width / 2, line.y + 60, { steps: 4 });
  await p.mouse.up();
  await until("the dragged line", async () => (await high()) < before + 20);
  const kept = await high();
  await go(p, "Settings");
  await home(p);
  check(Math.abs((await high()) - kept) < 2, "the height was forgotten");
  step("the line between the halves moves by hand and by key, and stays");

  // Looking into another tab opens nothing.
  await pick(p, "Folder Photos");
  const recent = await p.waitForSelector(".foot .tab:nth-child(2)");
  await recent.hover();
  await until("the look into Recent", () => p.$(".look-into .tile"));
  const [panel, tab] = [await (await p.$(".look-into")).boundingBox(), await recent.boundingBox()];
  check(panel.y + panel.height <= tab.y + 1 && panel.x >= 0, "the look lies over its tab");
  check((await here(p)) === "Photos", "a look opened the place");
  await audit(p, "the look into a tab");
  await shot(p, "96-look-in");
  await p.click(".look-into .tile");
  await until("the file in its folder", async () => (await chosen(p)).length === 1 && !(await p.$(".look-into")));
  await recent.hover();
  await p.waitForSelector(".look-into");
  await p.keyboard.press("Escape");
  await until("Escape ends the look", async () => !(await p.$(".look-into")));
  await p.mouse.move(700, 300);
  step("a look into a tab shows its first items and opens one of them");

  // A name is typed in the place of the item, and a taken one says so there.
  await home(p);
  await pick(p, "Folder Work");
  await pick(p, "read.txt");
  await p.focus('.content [role="listbox"]');
  await keys(p, "F2");
  await p.waitForSelector(".name-field", { visible: true });
  check((await p.$eval(".name-field", (e) => e.value.slice(e.selectionStart, e.selectionEnd))) === "read", "the ending is selected with the name");
  await keys(p, "Escape");
  await until("no field", async () => !(await p.$(".name-field")));
  await p.focus('.content [role="listbox"]');
  await p.keyboard.press("Escape");
  await mark(p, "Folder Plans");
  await press(p, "Rename");
  await call(p, "Bills");
  await see(p, "Bills is in this folder already");
  await audit(p, "a name that is taken");
  await shot(p, "97-name-taken");
  await keys(p, "Escape");
  await until("no field", async () => !(await p.$(".name-field")));
  // A name without its ending keeps the ending.
  await pick(p, "read.txt");
  await press(p, "Rename");
  await call(p, "letter");
  await see(p, "read.txt is now letter.txt.");
  await row(p, "letter.txt");
  await press(p, "Undo");
  await row(p, "read.txt");
  check(!(await names(p)).includes("letter.txt"), "the name was not taken back");
  step("a name is typed in place, a taken one is told, and Undo gives the old one back");

  // Moving opens the folders as columns.
  await pick(p, "read.txt");
  await press(p, "Move to…");
  await p.waitForSelector(".dialog .browser");
  check(await p.$eval(".dialog .btn.primary", (b) => b.disabled), "it can move to where it is");
  await into(p, "Photos");
  await into(p, "Winter");
  check((await p.$$(".dialog .browser .column")).length === 3, "not one column for each folder");
  await audit(p, "the dialog that asks for a folder");
  await shot(p, "98-move");
  await press(p, "Move here");
  await see(p, "Moved 1 item.");
  await until("it has left", async () => !(await names(p)).includes("read.txt"));
  await press(p, "Undo");
  await row(p, "read.txt");
  // A folder goes nowhere into itself.
  await mark(p, "Folder Plans");
  await press(p, "Move to…");
  await p.waitForSelector('.dialog [role="option"][aria-disabled="true"]');
  await press(p, "Cancel");
  await gone(p, "Move here");
  step("the dialog shows the folders as columns, and a move is taken back");

  // Items that are selected among the tiles leave the others in place.
  await home(p);
  for (const n of ["a.png", "b.png", "c.png"]) make(n, png(60, 40, [90, 120, 150]));
  await choose(p, ["a.png", "b.png", "c.png"]);
  await row(p, "c.png");
  await until("the uploads", async () => !(await p.$(".tray")));
  await p.keyboard.press("Escape");
  const tile = (n) => p.waitForSelector(`.spread .tile[aria-label*="${n}"]`, { visible: true });
  await p.keyboard.down("Control");
  await (await tile("a.png")).click();
  await (await tile("b.png")).click();
  await p.keyboard.up("Control");
  await see(p, "2 items selected");
  check((await p.$$(".spread .tile")).length === 5, "the tiles went away during the selection");
  await audit(p, "two selected tiles");
  await press(p, "Move to trash");
  await see(p, "2 items are in the trash.");
  await (await tile("c.png")).click();
  await until("the picture alone", () => p.$(".show img"));
  check(!(await p.$(".seg")), "the choice between tiles and list shows with a file");
  step("tiles stay during a selection; one file takes the place of all");

  // The full screen covers everything, and its last button closes it.
  await press(p, "Full screen");
  const box = await until("the full screen", async () => (await p.$(".viewer")) && p.$eval(".viewer", (e) => [e.getBoundingClientRect().width, e.getBoundingClientRect().height, innerWidth, innerHeight]));
  check(box[0] === box[2] && box[1] === box[3], `the full screen covers ${box}`);
  await audit(p, "the full screen");
  await press(p, "Close");
  await until("no full screen", async () => !(await p.$(".viewer")));

  // The trash, laid out as the files.
  await go(p, "Trash");
  await pick(p, "a.png");
  await until("its picture", () => p.$(".show img"));
  await audit(p, "the trash");
  await press(p, "Put back");
  await see(p, "a.png is back in the top of the vault.");
  await pick(p, "b.png");
  await press(p, "Delete forever");
  await see(p, "Delete b.png forever?");
  await press(p, "Keep it");
  await button(p, "Put back");
  await home(p);
  await row(p, "a.png");
  step("the trash shows what an item is, and puts it back where it was");

  // Results stay one step behind an item that was opened from them.
  await p.keyboard.press("/");
  await p.keyboard.type("bills");
  await see(p, "1 match on this device");
  await pick(p, "Folder Bills");
  await until("the folder of the result", async () => (await here(p)) === "Bills");
  await press(p, "Results for “bills”");
  await until("the results with the opened one selected", async () => (await p.$(".content.far")) && (await chosen(p)).join() === "Bills");
  step("a stroke begins the search, and the results are one step back");

  for (const place of ["Settings", "Devices", "Storage and copies", "Transfers", "Shared", "Recent"]) {
    await go(p, place);
    await sleep(400);
    await audit(p, place);
  }
  await p.setViewport({ width: 390, height: 844 });
  await go(p, "Files");
  await sleep(300);
  await audit(p, "a narrow window");
  step("axe finds nothing on the other pages and in a narrow window");
});
