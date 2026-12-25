// The file view: long names, deep folders, the grid, large text, what a
// screen reader is told, previews of texts, PDF files and pictures, the
// search and the recent files.
//
//   node test/browse.mjs <service url> <work folder>

import { readFileSync } from "node:fs";
import { choose, drop, files, go, home, make, menu, newVault, pdf, pick, png, press, revision, row, see, shot, sleep, step, steps, until } from "./lib.mjs";
import { join } from "node:path";

const MARK = "WEB-PLAINTEXT";
const axe = readFileSync(new URL("../node_modules/axe-core/axe.min.js", import.meta.url), "utf8");
async function audit(p, what) {
  await p.evaluate(`${axe}; void 0`);
  const bad = await p.evaluate(async () => (await axe.run(document, { resultTypes: ["violations"], runOnly: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"],
    // An experimental rule that wants the columns of a row as one phrase. The
    // name of a row holds them all and begins with its worst mark on purpose.
    rules: { "label-content-name-mismatch": { enabled: false } } })).violations.map((v) => `${v.id}: ${v.nodes.slice(0, 3).map((n) => `${n.html.slice(0, 160)} ${n.failureSummary}`).join(" | ")}`));
  if (bad.length) throw new Error(`${what}:\n${bad.join("\n")}`);
}
const list = '.content [role="listbox"]';
const first = (p) => p.$$eval('.content [role="option"]', (l) => l.map((e) => [Number(e.getAttribute("aria-posinset")), e.getAttribute("aria-label")]).sort((a, b) => a[0] - b[0]).map((x) => x[1]));

await steps("browse", {}, async (p) => {
  const elsewhere = [];
  p.on("request", (r) => /^(https?|wss?):/.test(r.url()) && new URL(r.url()).hostname !== "127.0.0.1" && elsewhere.push(r.url()));
  await newVault(p);
  await audit(p, "an empty folder");

  // A tree of 100 folders: the tray at once, and one revision for them all.
  const before = await revision(p);
  await home(p);
  await see(p, "This folder is empty");
  const tree = Object.fromEntries(Array.from({ length: 100 }, (_, i) => [`Tree/part ${i % 10}/leaf ${i}/`, ""]));
  const shows = p.evaluate(() => new Promise((done) => {
    const from = performance.now();
    (function look() {
      if (document.querySelector('[aria-label="Preparing"]')) done(performance.now() - from);
      else setTimeout(look, 5);
    })();
  }));
  await drop(p, tree);
  const after = await shows;
  await row(p, "Folder Tree");
  const added = (await revision(p)) - before;
  if (after > 1000 || added !== 1) throw new Error(`the tray after ${after} ms, ${added} revisions`);
  step(`111 folders of a drop are one revision; the tray showed after ${Math.round(after)} ms`);

  // Eight levels down the open folder has its whole name.
  await home(p);
  const levels = Array.from({ length: 8 }, (_, i) => `Level ${i + 1} of the deep tree`);
  await drop(p, { [`${levels.join("/")}/`]: "" });
  for (const l of levels) await pick(p, `Folder ${l}`);
  await see(p, "This folder is empty");
  const whole = () => p.$eval(".crumbs .here", (e) => e.textContent.startsWith("Level 8") && e.scrollWidth <= e.clientWidth);
  if (!(await whole())) throw new Error("the open folder is cut at 1280 px");
  await shot(p, "60-deep");
  await p.setViewport({ width: 390, height: 800 });
  await sleep(200);
  if (!(await whole())) throw new Error("the open folder is cut at 390 px");
  await shot(p, "61-deep-narrow");
  await p.setViewport({ width: 1280, height: 800 });
  await menu(p, "Folders above", levels[1]);
  await row(p, `Folder ${levels[2]}`);
  step("the breadcrumbs keep the open folder whole, and the menu leads up");

  // Names, texts, a PDF and pictures.
  await home(p);
  const long = `A very long name of a report that says ${"much ".repeat(14)}and ends with final 2.pdf`;
  make("notes.md", `${MARK} <script>document.title = "ran"</script> **not bold**\n`);
  make("no-text.txt", Buffer.from([0x57, 0, 0xff, 0xfe, 1, 2, 3]));
  make("large.log", Buffer.from(`${MARK} é `.repeat(80_000)));
  make(long, pdf(["Page one", "Page two", "Page three"]));
  make("logo.png", png(640, 480, [0, 0, 0, 0]));
  make("red.png", png(900, 600, [200, 30, 30]));
  make("sea.png", png(600, 900, [30, 90, 200]));
  await choose(p, ["notes.md", "no-text.txt", "large.log", long, "logo.png", "red.png", "sea.png"]);
  for (const n of ["notes.md", "no-text.txt", "large.log", "logo.png", "red.png", "sea.png"]) await row(p, n);
  // The rows move up when the files on their way above them have arrived.
  await until("the uploads", async () => !(await p.$(".tray")));
  await pick(p, "and ends with final 2.pdf");
  const cut = await p.evaluate(() => [...document.querySelectorAll(".content .item")].find((e) => e.textContent.includes("A very long")).querySelector(".cut-name").textContent.endsWith("inal 2.pdf"));
  if (!cut) throw new Error("the end of a long name is cut off");
  await pick(p, "and ends with final 2.pdf");
  await until("the first page", () => p.$('.sheet[aria-label="Page 1"] canvas'));
  if ((await p.$eval(".details h3", (e) => e.textContent)) !== long) throw new Error("the panel does not hold the whole name");
  await until("the sheets of all pages", async () => (await p.$$(".sheets .sheet")).length === 3);
  await p.$eval(".sheets", (e) => e.querySelectorAll(".sheet")[1].scrollIntoView());
  await until("the second page", () => p.$('.sheet[aria-label="Page 2"] canvas'));
  await see(p, "Page 2 of 3 pages");
  const drawn = await p.$eval('.sheet[aria-label="Page 2"] canvas', (c) => {
    const d = c.getContext("2d").getImageData(0, 0, c.width, c.height).data;
    let dark = 0;
    let blue = 0;
    for (let i = 0; i < d.length; i += 4) {
      if (d[i] < 60 && d[i + 2] < 60) dark++;
      if (d[i + 2] > 180 && d[i] < 100) blue++;
    }
    return { dark, blue };
  });
  if (drawn.dark < 60 || drawn.blue < 500) throw new Error(`the page is not drawn: ${JSON.stringify(drawn)}`);
  await shot(p, "62-pdf");
  await pick(p, "notes.md");
  await see(p, '<script>document.title = "ran"</script>');
  await shot(p, "63-text");
  await pick(p, "large.log");
  await see(p, "Only the first MiB shows here.");
  await pick(p, "no-text.txt");
  await see(p, "This file is not a text");
  if (elsewhere.length) throw new Error(`requests to other places: ${elsewhere}`);
  if (await p.evaluate(() => document.title === "ran")) throw new Error("a script of a file ran");
  step("a PDF shows its pages, a text its letters, and nothing in them runs or loads");

  // A transparent picture is white, and the viewer goes through the pictures.
  await pick(p, "logo.png");
  await until("the preview", () => p.$(".show img"));
  const corner = await p.$eval(".show img", async (e) => {
    await e.decode();
    const c = document.createElement("canvas");
    c.width = c.height = 2;
    c.getContext("2d").drawImage(e, 0, 0, 2, 2);
    return [...c.getContext("2d").getImageData(0, 0, 1, 1).data];
  });
  if (corner.some((x) => x < 250)) throw new Error(`the corner of the logo is ${corner}`);
  await press(p, "Show the picture larger");
  await until("the viewer", () => p.$(".viewer img"));
  const shown = () => p.$eval(".viewer h2", (e) => e.textContent);
  for (const n of ["no-text.txt", "notes.md"]) {
    await p.keyboard.press("ArrowRight");
    await until(`${n} in full screen`, async () => (await shown()) === n);
  }
  await until("the text in full screen", () => p.$(".viewer pre"));
  await p.keyboard.press("ArrowRight");
  await until("the next picture", async () => (await shown()) === "red.png" && (await p.$(".viewer .show img")));
  await shot(p, "64-viewer");
  await p.keyboard.press("ArrowRight");
  await until("the picture after it", async () => (await shown()) === "sea.png");
  await p.keyboard.press("Escape");
  await until("the list", async () => !(await p.$(".viewer")));
  await until("the selection follows", () => p.$eval(".details h3", (e) => e.textContent === "sea.png"));
  await p.focus(list);
  await p.keyboard.press("Space");
  await until("the viewer by keyboard", () => p.$(".viewer"));
  await p.evaluate(() => history.back());
  await until("Back closes it", async () => !(await p.$(".viewer")));
  await audit(p, "an open picture");
  await p.focus(list);
  await p.keyboard.press("Escape");
  step("transparent is white; the viewer opens, goes on with the arrows and closes with Escape and Back");

  // The grid, large text, dark.
  await press(p, "Show as list");
  await until("rows above", () => p.$(".spread .item"));
  await audit(p, "the list");
  await press(p, "Show as grid");
  await until("the grid", () => p.$(".tile"));
  await sleep(300);
  await audit(p, "the grid");
  const below = await p.$eval(".tile .strip", (s) => s.getBoundingClientRect().top >= s.closest(".tile").querySelector(".name").getBoundingClientRect().bottom - 1);
  if (!below) throw new Error("the marks are beside the name");
  await shot(p, "65-grid");
  await p.evaluate(() => (document.documentElement.style.fontSize = "162.5%"));
  await p.evaluate(() => dispatchEvent(new Event("resize")));
  await p.setViewport({ width: 1200, height: 800 });
  await sleep(300);
  await shot(p, "66-large-text");
  const wide = await p.$$eval(".item > *, .head > *", (l) => l.filter((e) => e.offsetParent && !e.matches(".name") && e.scrollWidth > e.clientWidth + 1).map((e) => e.outerHTML.slice(0, 100)));
  const out = await p.$$eval(".tools > *", (l) => l.filter((e) => e.offsetParent && e.getBoundingClientRect().right > innerWidth).length);
  if (out) throw new Error("tools lie outside the window with large text");
  if (wide.length) throw new Error(`cut at 200 percent: ${wide}`);
  await p.evaluate(() => (document.documentElement.style.fontSize = ""));
  await p.setViewport({ width: 1280, height: 800 });
  step("axe finds nothing in the empty folder, the list and the grid; large text loses nothing");

  // The search sorts, counts and stays in a folder.
  make("sorted-a.txt", `${MARK} ${"x".repeat(5000)}`);
  make("sorted-b.txt", `${MARK} y`);
  await choose(p, ["sorted-a.txt", "sorted-b.txt"]);
  await row(p, "sorted-b.txt");
  await p.type('input[type="search"]', "sorted");
  await see(p, "2 matches on this device");
  await until("sizes in the results", () => p.$$eval(".content .item .size", (l) => l.length === 2 && l.every((e) => e.textContent)));
  await press(p, "Sort by Size");
  await until("the largest first", async () => (await first(p))[0].includes("sorted-a"));
  await press(p, "Sort by Size, now descending");
  await until("the smallest first", async () => (await first(p))[0].includes("sorted-b"));
  await press(p, "Clear search");
  await pick(p, "Folder Tree");
  await row(p, "Folder part 0");
  await p.type('input[type="search"]', "leaf");
  await see(p, "100 matches on this device");
  await p.$eval('input[type="search"]', (e) => ((e.value = ""), e.dispatchEvent(new Event("input", { bubbles: true }))));
  await p.type('input[type="search"]', "sorted");
  await see(p, "2 matches");
  await p.click('.details .check input');
  await see(p, "Nothing matches");
  await p.click('.details .check input');
  await pick(p, "sorted-b.txt");
  await press(p, "Show in folder");
  await until("the item in its folder", () => p.$$eval('.content [role="option"][aria-selected="true"]', (l) => l.length === 1 && l[0].getAttribute("aria-label").includes("sorted-b.txt")));

  // Recent files come first by their arrival.
  await go(p, "Recent");
  await row(p, "sorted-a.txt");
  const recent = await first(p);
  if (recent.length !== 9 || !/sorted-/.test(recent[0]) || recent.some((x) => x.includes("Folder"))) throw new Error(`recent: ${recent}`);
  await see(p, "from First browser");
  await shot(p, "67-recent");
  step("results sort and count, Show in folder selects, and Recent begins with the newest");

  // The place in a long list is there again after a look at something else.
  await home(p);
  await drop(p, Object.fromEntries(Array.from({ length: 200 }, (_, i) => [`Long/row ${String(i).padStart(3, "0")}/`, ""])));
  await pick(p, "Folder Long");
  await row(p, "Folder row 000");
  await p.$eval(".content", (e) => (e.scrollTop = 2200));
  const top = await until("the scrolled rows", async () => (await p.$$eval(".content .item", (l) => l.some((e) => e.textContent.includes("row 095")))) && p.$eval(".content", (e) => e.scrollTop));
  // The drop hint lies over the visible part of a scrolled list.
  const hint = await p.evaluate(async () => {
    const e = new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: new DataTransfer() });
    e.dataTransfer.items.add(new File(["x"], "x.txt"));
    [...document.querySelectorAll(".content .item")].find((x) => x.textContent.includes("row 095")).dispatchEvent(e);
    await new Promise((r) => requestAnimationFrame(r));
    const h = document.querySelector(".drop-hint span").getBoundingClientRect();
    const target = document.querySelector(".item.target").getBoundingClientRect();
    return { text: document.querySelector(".drop-hint").textContent, inside: h.top > 0 && h.bottom < innerHeight, target: target.top > 0 && target.bottom < innerHeight };
  });
  if (!hint.inside || !hint.target || !hint.text.endsWith("row 095")) throw new Error(`the hint in a scrolled list: ${JSON.stringify(hint)}`);
  await shot(p, "68-drop-scrolled");
  await p.evaluate(() => document.querySelector(".files").dispatchEvent(new DragEvent("dragend", { bubbles: true })));
  await go(p, "Transfers");
  await p.evaluate(() => history.back());
  await until("the same place", () => p.$eval(".content", (e, t) => Math.abs(e.scrollTop - t) < 40, top));
  const active = () => p.$eval(list, (e) => !!document.getElementById(e.getAttribute("aria-activedescendant")));
  await p.$eval(".content", (e) => (e.scrollTop = 6000));
  await sleep(200);
  if (!(await active())) throw new Error("the row with the focus is not in the document");
  step("the list keeps its place, its focus stays in the document, and the hint shows in a scrolled list");

  // More matches than the list holds are counted.
  await home(p);
  await drop(p, Object.fromEntries(Array.from({ length: 1005 }, (_, i) => [`Many/match ${i}/`, ""])));
  await row(p, "Folder Many");
  await p.type('input[type="search"]', "match");
  await see(p, "The first 1000 of 1005 matches; type more of the name");
  await shot(p, "69-many-matches");
  step("a search with too many matches says how many there are");
});
