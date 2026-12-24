// Downloads: a folder as one archive, damage inside it, and a page that was
// loaded past its service worker.
//
//   node test/take.mjs <page url> <work folder>
//
// TARGET is the storage folder.

import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { choose, downloads, drop, go, make, menu, newVault, pattern, pick, press, problems, row, says, shot, step, steps, unlock, until, url, work } from "./lib.mjs";

const MARK = "WEB-PLAINTEXT";
await steps("take", {}, async (p) => {
  await newVault(p);
  await drop(p, {
    "Holiday/Day 1/été.txt": `${MARK} été`, "Holiday/Day 1/empty.txt": "", "Holiday/Day 2/": "", "Holiday/plan.md": `${MARK} plan`,
  });
  await row(p, "Folder Holiday");
  await until("the uploads", async () => !(await p.$(".tray")));
  const big = pattern(20 << 20, MARK);
  make("big.bin", big);
  await choose(p, ["big.bin"]);
  await row(p, "big.bin");

  // A folder and a file together are one archive.
  await pick(p, "Folder Holiday");
  await p.keyboard.down("Control");
  await pick(p, "big.bin");
  await p.keyboard.up("Control");
  await menu(p, "2 selected", "Download");
  await go(p, "Transfers");
  await says(p, "Holiday and 1 more.zip", "Complete");
  const zip = join(downloads, "Holiday and 1 more.zip");
  await until("the archive", () => existsSync(zip) && statSync(zip).size > big.length && !existsSync(`${zip}.part`));
  // Two programs that did not write it: one reads the directory at the end
  // and every checksum, the other reads from the beginning to the end.
  const check = `import sys, zipfile
z = zipfile.ZipFile(sys.argv[1])
assert z.testzip() is None
print("\\n".join(z.namelist()))
z.extractall(sys.argv[2])`;
  const out = join(work, "unpacked");
  mkdirSync(out);
  const names = execFileSync("python3", ["-I", "-c", check, zip, out], { encoding: "utf8" }).trim().split("\n").sort();
  const want = ["Holiday/", "Holiday/Day 1/", "Holiday/Day 1/empty.txt", "Holiday/Day 1/été.txt", "Holiday/Day 2/", "Holiday/plan.md", "big.bin"].sort();
  if (JSON.stringify(names) !== JSON.stringify(want)) throw new Error(`the archive holds ${names}`);
  const same = (dir) => {
    if (!readFileSync(join(dir, "big.bin")).equals(big)) throw new Error("big.bin differs");
    if (readFileSync(join(dir, "Holiday/Day 1/été.txt"), "utf8") !== `${MARK} été`) throw new Error("a small file differs");
    if (readFileSync(join(dir, "Holiday/Day 1/empty.txt")).length || !existsSync(join(dir, "Holiday/Day 2"))) throw new Error("an empty item is missing");
  };
  same(out);
  try {
    execFileSync("bsdtar", ["--version"]);
    const second = join(work, "streamed");
    mkdirSync(second);
    execFileSync("bsdtar", ["-xf", "-", "-C", second], { input: readFileSync(zip), env: { ...process.env, LC_ALL: "C.UTF-8" } });
    same(second);
  } catch (e) {
    if (e.code !== "ENOENT") throw e;
  }
  step("a folder and a file came as one archive; two other programs unpack it");

  // After a forced reload the page is not under its service worker.
  await p.evaluateOnNewDocument(() => (window.controlled = !!navigator.serviceWorker.controller));
  await Promise.all([p.waitForNavigation(), p.evaluate(() => void setTimeout(() => location.reload(true)))]);
  await unlock(p);
  if (await p.evaluate(() => window.controlled)) throw new Error("the reload did not go past the service worker");
  await p.evaluate(() => {
    const click = HTMLAnchorElement.prototype.click;
    HTMLAnchorElement.prototype.click = function () {
      window.gave = this.href;
      return click.call(this);
    };
  });
  await pick(p, "big.bin", { count: 2 });
  await press(p, "Download");
  await go(p, "Transfers");
  await says(p, "big.bin", "Complete");
  if (!(await p.evaluate(() => window.gave.includes("/_stream/")))) throw new Error("the file was put together in memory");
  step("a page without control asked its worker and streamed the file");

  // Damage in the storage breaks the archive off.
  let damaged = 0;
  const walk = (d) => {
    for (const f of readdirSync(d, { withFileTypes: true })) {
      const path = join(d, f.name);
      if (f.isDirectory()) walk(path);
      else if (statSync(path).size > 4_000_000) {
        const b = readFileSync(path);
        b[b.length >> 1] ^= 1;
        writeFileSync(path, b);
        damaged++;
      }
    }
  };
  walk(process.env.TARGET);
  if (!damaged) throw new Error("no stored object was found");
  await p.goto(url);
  await unlock(p);
  await pick(p, "Folder Holiday");
  await p.keyboard.down("Control");
  await pick(p, "big.bin");
  await p.keyboard.up("Control");
  await menu(p, "2 selected", "Download");
  await go(p, "Transfers");
  await says(p, "Holiday and 1 more.zip", "Failed");
  await shot(p, "85-damaged-archive");
  problems.length = 0;
  step("an archive with a damaged file fails and says so");
});
