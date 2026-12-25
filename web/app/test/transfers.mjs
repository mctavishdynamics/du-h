// Uploads are never lost without a word: names that are taken, pauses,
// lock, reload, drops.
//
//   node test/transfers.mjs <service url> <work folder>

import { join } from "node:path";
import { call, choose, files, go, gone, home, job, make, newVault, pattern, pick, press, row, says, see, shot, sleep, step, steps, unlock, until, url } from "./lib.mjs";

const MARK = "WEB-PLAINTEXT";
const MIB = 1024 * 1024;

await steps("transfers", {}, async (p) => {
  // Notes what the page asks its worker for.
  await p.evaluateOnNewDocument(() => {
    window.asked = [];
    const real = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function (m, ...rest) {
      if (m?.t === "call") window.asked.push({ op: m.req.op, at: performance.now() });
      return real.call(this, m, ...rest);
    };
  });
  await newVault(p);
  make("report.txt", `${MARK} first`);
  make("same.txt", `${MARK} same`);
  await choose(p, ["report.txt", "same.txt"]);
  await row(p, "report.txt");
  await row(p, "same.txt");

  // The owner looks at Transfers before the names are checked.
  make("report.txt", `${MARK} second, longer`);
  make("n1.txt", `${MARK} one`);
  make("n2.txt", `${MARK} two`);
  await choose(p, ["report.txt", "same.txt", "n1.txt", "n2.txt"]);
  await p.evaluate(() => document.querySelector('.foot button[aria-label^="Transfers"]').click());
  await see(p, "This name is taken");
  if (!(await p.evaluate(() => document.title.startsWith("Transfers")))) throw new Error("the question did not show over Transfers");
  await says(p, "n1.txt", "Complete");
  await says(p, "n2.txt", "Complete");
  await shot(p, "40-question-over-transfers");
  await p.keyboard.press("Escape");
  await gone(p, "This name is taken");
  await see(p, "report.txt was skipped.");
  await see(p, "1 file is in the vault already.");
  step("files with free names go on while a question waits; Escape leaves out one file and says so");

  // Paused uploads hold no place, and Pause works with a limit.
  await p.select("select", "1048576");
  const long = ["a.bin", "b.bin", "c.bin"];
  for (const n of long) make(n, pattern(20 * MIB, MARK));
  make("d.bin", pattern(9 * MIB, MARK));
  make("late.txt", `${MARK} late`);
  await home(p);
  await choose(p, [...long, "d.bin"]);
  await go(p, "Transfers");
  await says(p, "a.bin", "Transferring");
  await says(p, "d.bin", "Queued");
  await press(p, "Cancel d.bin");
  await says(p, "d.bin", "Canceled", 1500);
  await until("a confirmed part", async () => (await job(p, "a.bin")).done > 0 || (await job(p, "b.bin")).done > 0);
  await press(p, "Pause all");
  for (const n of long) await says(p, n, "Paused", 1500);
  await shot(p, "41-paused");
  const before = await Promise.all(long.map((n) => job(p, n)));
  await home(p);
  await choose(p, ["late.txt"]);
  await row(p, "late.txt");
  await go(p, "Transfers");
  await says(p, "late.txt", "Complete");
  await sleep(5000);
  const after = await Promise.all(long.map((n) => job(p, n)));
  if (after.some((j, i) => j.done !== before[i].done || !j.text.startsWith("Paused"))) throw new Error(`a paused upload moved: ${JSON.stringify([before, after])}`);
  step("three paused uploads stay still, let another one pass, and a queued one is canceled at once");

  // Lock asks while something is not finished.
  await press(p, "Resume all");
  await says(p, "a.bin", "Transferring");
  await press(p, "Lock");
  await see(p, "3 transfers are not finished");
  await shot(p, "42-lock-question");
  await press(p, "Keep working");
  await gone(p, "3 transfers are not finished");
  await p.select("select", "0");
  for (const n of long) await says(p, n, "Complete", 60000);
  await home(p);
  await pick(p, "a.bin");
  await press(p, "Verify now");
  await see(p, "matches the digest of its source");
  // The place in the list stays with its file when the order changes.
  await press(p, "Sort by Name, now ascending");
  await p.focus('.content [role="listbox"]');
  await p.keyboard.press("Enter");
  await until("the selected file in full screen", () => p.$eval(".viewer h2", (e) => e.textContent === "a.bin"));
  await press(p, "Close");
  await until("the list again", async () => !(await p.$(".viewer")));
  await press(p, "Sort by Name, now descending");
  // Going to the open folder leaves the search.
  await p.type('input[type="search"]', "report");
  await see(p, "1 match on this device");
  await home(p);
  await row(p, "a.bin");
  step("Lock asked first; the uploads went on after a pause, and the file is whole");

  // Everything that was chosen is known after a reload, by name.
  await go(p, "Transfers");
  await press(p, "Clear finished");
  await p.select("select", "1048576");
  await home(p);
  const ten = Array.from({ length: 10 }, (_, i) => `letter-${i}.bin`);
  for (const n of ten) make(n, pattern(3 * MIB, MARK));
  await choose(p, ten);
  await go(p, "Transfers");
  await says(p, "letter-0.bin", "Complete");
  await sleep(300);
  const done = [];
  for (const n of ten) if ((await job(p, n)).text.startsWith("Complete")) done.push(n);
  await p.goto(url);
  await unlock(p);
  await go(p, "Transfers");
  await see(p, "Interrupted when this page closed");
  if ((await p.$eval("select", (e) => e.value)) !== "1048576") throw new Error("the upload limit was forgotten");
  const listed = await p.$$eval(".line .file-name", (l) => l.map((e) => e.textContent));
  const missing = ten.filter((n) => !done.includes(n) && !listed.includes(n));
  // One more may have ended between the look and the reload.
  if (missing.length > 1 || listed.length < 5) throw new Error(`after the reload: done ${done}, listed ${listed}`);
  await shot(p, "43-interrupted");
  await p.setViewport({ width: 390, height: 800 });
  await shot(p, "43-interrupted-narrow");
  await p.setViewport({ width: 1280, height: 800 });
  const plain = await p.evaluate(() => new Promise((resolve) => {
    const r = indexedDB.open("drive", 1);
    r.onsuccess = () => (r.result.transaction("uploads").objectStore("uploads").getAll().onsuccess = (e) => {
      r.result.close();
      const text = e.target.result.map((u) => JSON.stringify({ ...u, data: undefined, note: atob(u.note) }) + (u.data ? new TextDecoder("latin1").decode(u.data) : "")).join();
      resolve(e.target.result.length === 0 || text.includes("letter"));
    });
  }));
  if (plain) throw new Error("the browser keeps the name of an interrupted file readable");
  await (await p.waitForSelector('.section .actions input[type="file"]')).uploadFile(...listed.map((n) => join(files, n)));
  await gone(p, "Interrupted when this page closed");
  for (const n of listed) await says(p, n, "Complete", 60000);
  await home(p);
  for (const n of ten) await row(p, n);
  step("after a reload every file that was not stored is listed by name and goes on");

  // Drops: nowhere may the browser open the file; the target is fixed when
  // the drop happens; the hint shows in a scrolled list.
  const refused = await p.evaluate(() =>
    [".foot", ".bar", ".content", ".frame"].map((s) => {
      const e = new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: new DataTransfer() });
      e.dataTransfer.items.add(new File(["x"], "x.txt"));
      document.querySelector(s).dispatchEvent(e);
      return e.defaultPrevented;
    }));
  if (refused.includes(false)) throw new Error(`a drop beside the list leaves the vault: ${refused}`);
  await press(p, "New folder");
  await call(p, "Elsewhere");
  await row(p, "Folder Elsewhere");
  await gone(p, "Saving");
  await p.evaluate(() => {
    const e = new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: new DataTransfer() });
    e.dataTransfer.items.add(new File(["x"], "x.txt"));
    [...document.querySelectorAll('.content [role="option"]')].find((x) => x.getAttribute("aria-label").startsWith("Folder Elsewhere")).dispatchEvent(e);
  });
  await see(p, "Drop to upload into Elsewhere");
  if (!(await p.$(".item.target"))) throw new Error("the folder under the pointer is not marked");
  await shot(p, "44-drop");
  await p.evaluate(() => document.querySelector(".files").dispatchEvent(new DragEvent("dragend", { bubbles: true })));
  // A folder that is dragged onto itself stays, without a message.
  const itself = await p.evaluate(() => {
    const at = [...document.querySelectorAll('.content [role="option"]')].find((x) => x.getAttribute("aria-label").startsWith("Folder Elsewhere"));
    const dataTransfer = new DataTransfer();
    window.asked = [];
    const send = (t) => {
      const e = new DragEvent(t, { bubbles: true, cancelable: true, dataTransfer });
      at.dispatchEvent(e);
      return e.defaultPrevented;
    };
    send("dragstart");
    const over = send("dragover");
    send("drop");
    return over || window.asked.some((x) => x.op === "moveItem");
  });
  if (itself) throw new Error("a folder takes itself as a target");
  await p.evaluate(() => {
    const file = { isFile: true, name: "slowly.txt", file: (ok) => ok(new File(["WEB-PLAINTEXT slow"], "slowly.txt")) };
    let given = false;
    const dir = { isFile: false, name: "Tree", createReader: () => ({ readEntries: (ok) => setTimeout(() => ok(given ? [] : ((given = true), [file])), 1500) }) };
    const e = new Event("drop", { bubbles: true, cancelable: true });
    e.dataTransfer = { types: ["Files"], getData: () => "", items: [{ kind: "file", webkitGetAsEntry: () => dir }] };
    document.querySelector(".content").dispatchEvent(e);
  });
  await see(p, "Reading what you chose");
  await shot(p, "45-preparing");
  await pick(p, "Folder Elsewhere");
  await see(p, "This folder is empty");
  await sleep(3500);
  if (await p.evaluate(() => !document.querySelector(".files").innerText.includes("This folder is empty"))) throw new Error("the drop went to the folder that was opened later");
  await home(p);
  await pick(p, "Folder Tree");
  await row(p, "slowly.txt");
  step("a drop goes where it was dropped, and no surface opens a dropped file");
});
