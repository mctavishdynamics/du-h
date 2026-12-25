// Uploads end while the pointer is over the list: the rows stay where they
// are, and a click reaches the file that it aims at.
//
//   node test/still.mjs <page url> <work folder>

import { execFileSync } from "node:child_process";
import { join } from "node:path";
import { choose, drop, files, go, home, make, newVault, pdf, pick, press, relay, row, shot, sleep, step, steps, until, url } from "./lib.mjs";

const rules = relay(Number(new URL(url).port), process.env.SERVICE);
const MARK = "WEB-PLAINTEXT";
const count = (p) => p.evaluate(() => Number(document.querySelector('.content [role="option"]')?.getAttribute("aria-setsize") ?? 0));
const names = (p) => p.$$eval('.content [role="option"]', (l) => l.map((e) => [Number(e.getAttribute("aria-posinset")), /\. (?:Folder )?([^,]+)/.exec(e.getAttribute("aria-label"))[1]]).sort((a, b) => a[0] - b[0]).map((x) => x[1]));

await steps("still", {}, async (p) => {
  await newVault(p);
  await p.mouse.move(5, 5);
  const old = Array.from({ length: 12 }, (_, i) => `m-${10 + i}.txt`);
  await drop(p, Object.fromEntries(old.map((n) => [n, `${MARK} ${n}`])));
  await until("the first files", async () => (await count(p)) === 12 && !(await p.$(".arriving")));

  // More than the list names one by one, before and after the others.
  const more = Array.from({ length: 20 }, (_, i) => `${i % 2 ? "a" : "z"}-${10 + i}.txt`);
  for (const n of more) make(n, `${MARK} ${n}`);
  let held = true;
  rules.of = (r) => (held && r.method === "PUT" ? { hang: true } : null);
  await choose(p, more);
  await p.waitForSelector(".arriving");
  const place = () => p.$eval(".content", (c) => c.scrollHeight);
  const high = await place();
  const aim = await row(p, "m-11.txt");
  await aim.evaluate((e) => e.scrollIntoView({ block: "center" }));
  await sleep(200);
  const box = await aim.boundingBox();
  await p.mouse.move(box.x + 60, box.y + box.height / 2);
  // Every frame says what is under the pointer from here on.
  await p.evaluate((x, y) => {
    window.under = new Set();
    (function look() {
      window.under.add(document.elementFromPoint(x, y)?.closest('[role="option"], .arriving')?.innerText.split("\n")[0]);
      window.watch = requestAnimationFrame(look);
    })();
  }, box.x + 60, box.y + box.height / 2);
  held = false;
  await until("all files", async () => (await count(p)) === 32);
  await until("the last upload", () => p.evaluate(() => !document.querySelector(".tray")));
  await shot(p, "s1-pointer-over-the-list");
  await p.mouse.down();
  await p.mouse.up();
  const chosen = await p.$$eval('.content [role="option"][aria-selected="true"]', (l) => l.map((e) => e.getAttribute("aria-label")));
  const under = await p.evaluate(() => (cancelAnimationFrame(window.watch), [...window.under]));
  if (under.length !== 1 || chosen.length !== 1 || !chosen[0].includes("m-11.txt")) throw new Error(`under the pointer: ${under}; chosen: ${chosen}`);
  // Each file is there once, and none of them left a gap.
  const [left, now, one] = [(await p.$$(".arriving")).length, await place(), (await (await p.$('.content [role="option"]')).boundingBox()).height];
  if (left || now > high + 7 * one + 1) throw new Error(`the uploads left ${left} rows; ${high} px became ${now} px, ${one} px a row`);
  step(`20 uploads ended and the row under the pointer stayed: ${under}`);

  // The pointer leaves, and everything is in its order.
  await p.mouse.move(5, 5);
  await p.$eval(".content", (e) => (e.scrollTop = 0));
  await until("the order", async () => !(await p.$(".arriving")) && (await names(p))[0] === "a-11.txt");
  const all = await names(p);
  if (all.join() !== [...all].sort().join()) throw new Error(`the order after it: ${all}`);
  step("the list was in order once the pointer had left");

  // The same among the transfers, where a finished one belongs further down.
  held = true;
  const last = Array.from({ length: 4 }, (_, i) => `t-${10 + i}.txt`);
  for (const n of last) make(n, `${MARK} ${n}`);
  await choose(p, last);
  await p.waitForSelector(".arriving");
  await go(p, "Transfers");
  const line = (n) => p.evaluate((n) => {
    const e = [...document.querySelectorAll("section li")].find((l) => l.innerText.includes(n));
    const r = e?.getBoundingClientRect();
    return r && { group: e.closest("section").querySelector("h2").innerText, x: r.x + 60, y: r.y + r.height / 2 };
  }, n);
  await until("the transfers", async () => (await line("t-10.txt"))?.group === "In progress");
  const at = await line("t-10.txt");
  await p.mouse.move(at.x, at.y);
  held = false;
  await until("their end", () => p.evaluate(() => !document.querySelector(".tray") && ![...document.querySelectorAll("section li")].some((l) => /Uploading|Waiting|Saving/.test(l.innerText))));
  const then = await line("t-10.txt");
  if (then.y !== at.y || then.group !== at.group) throw new Error(`the transfer moved: ${JSON.stringify([at, then])}`);
  await p.mouse.move(5, 5);
  await until("its group", async () => (await line("t-10.txt")).group === "Finished");
  step("a transfer that ended stayed under the pointer, and went to the finished ones after it");

  // The vault changes while a video, a text and a PDF are open: none of them
  // starts again.
  execFileSync("/usr/bin/ffmpeg", ["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=160x90:rate=10", "-t", "20", "-c:v", "libvpx", join(files, "film.webm")]);
  make("leaf.pdf", pdf([`${MARK} page one`, `${MARK} page two`]));
  await home(p);
  await choose(p, ["film.webm", "leaf.pdf"]);
  let n = 0;
  const open = async (name, what, start) => {
    await pick(p, name);
    if (start) await press(p, start);
    await p.waitForSelector(`.panel ${what}`);
    await p.$eval(`.panel ${what}`, (e) => (e.same = true));
    const other = `later-${++n}.txt`;
    make(other, `${MARK} ${other}`);
    await choose(p, [other]);
    await row(p, other);
    await until("the end of its upload", () => p.evaluate(() => !document.querySelector(".tray")));
    if (!(await p.evaluate((w) => document.querySelector(`.panel ${w}`)?.same === true, what))) throw new Error(`${name} started again when ${other} came`);
  };
  await open("film.webm", "video", "Play");
  await press(p, "Stop");
  await open("m-12.txt", "pre");
  await open("leaf.pdf", "canvas");
  step("a video, a text and a PDF stayed open while the vault changed");
});
