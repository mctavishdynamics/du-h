// What an earlier version of the page left in the browser still works, and
// a picture with transparency has a bright preview.
//
//   node test/earlier.mjs <service url> <work folder>

import { execFileSync } from "node:child_process";
import { statSync } from "node:fs";
import { join } from "node:path";
import { choose, files, go, home, job, make, newFolder, newVault, pattern, pick, press, says, see, shot, step, steps, unlock, until, url } from "./lib.mjs";

await steps("earlier", {}, async (p) => {
  await newVault(p);
  execFileSync("/usr/bin/ffmpeg", ["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=black@0.0:size=400x300,format=rgba", "-frames:v", "1", join(files, "logo.png")]);
  await choose(p, ["logo.png"]);
  await pick(p, "logo.png", { count: 2 });
  const pixel = await until("the preview", () => p.evaluate(() => {
    const i = document.querySelector(".show img");
    if (!i?.complete || !i.naturalWidth) return null;
    const c = document.createElement("canvas");
    c.width = c.height = 1;
    c.getContext("2d").drawImage(i, 0, 0);
    return [...c.getContext("2d").getImageData(0, 0, 1, 1).data];
  }));
  if (pixel[0] < 250) throw new Error(`the preview is dark: ${pixel}`);
  step("a transparent picture has a white preview");

  make("old.bin", pattern(40 * 1024 * 1024, "WEB-PLAINTEXT"));
  await go(p, "Transfers");
  await p.select("select", "5242880");
  await home(p);
  await choose(p, ["old.bin"]);
  await go(p, "Transfers");
  await until("confirmed parts", async () => (await job(p, "old.bin"))?.done >= 20);
  await p.goto(url);
  await p.waitForSelector("input");
  const { size, mtimeMs } = statSync(join(files, "old.bin"));
  const changed = await p.evaluate((size, mtimeMs) => new Promise((done) => {
    const r = indexedDB.open("drive", 1);
    r.onsuccess = () => {
      const tx = r.result.transaction("uploads", "readwrite");
      const s = tx.objectStore("uploads");
      s.getAll().onsuccess = (e) => {
        const { job, vaultId, data } = e.target.result[0];
        s.put({ job, vaultId, data, size, mtimeMs });
        tx.oncomplete = () => (r.result.close(), done(!!data));
      };
    };
  }), size, Math.floor(mtimeMs));
  if (!changed) throw new Error("no receipts were kept");
  await unlock(p);
  await go(p, "Transfers");
  await see(p, "A file whose name was not kept");
  await shot(p, "60-earlier");
  await (await p.waitForSelector('.line input[type="file"]')).uploadFile(join(files, "old.bin"));
  await until("the parts that arrived count", async () => (await job(p, "old.bin"))?.done >= 20);
  await p.select("select", "0");
  await says(p, "old.bin", "Complete", 60000);
  step("an upload that an earlier version left goes on with its receipts");

  // A note that this browser cannot read any more, and a second tab whose
  // view of the vault is older.
  await p.goto(url);
  await p.waitForSelector("input");
  await p.evaluate(() => new Promise((done) => {
    const r = indexedDB.open("drive", 1);
    r.onsuccess = () => {
      const tx = r.result.transaction(["uploads", "device"], "readwrite");
      tx.objectStore("device").get("current").onsuccess = (e) => tx.objectStore("uploads").put({ job: "x", vaultId: e.target.result.vaultId, note: "AAAA" });
      tx.oncomplete = () => (r.result.close(), done());
    };
  }));
  await unlock(p);
  await go(p, "Transfers");
  await see(p, "One more upload was interrupted");
  await see(p, "This browser can no longer read which file it was.");
  if (await p.$('.line input[type="file"]')) throw new Error("the page asks for a file that it does not know");
  await shot(p, "61-unreadable");
  await press(p, "Forget it");
  await see(p, "No transfers");
  step("an upload whose note cannot be read is told and forgotten");

  const head = () => p.evaluate(() => new Promise((done) => {
    const r = indexedDB.open("drive", 1);
    r.onsuccess = () => (r.result.transaction("device").objectStore("device").get("current").onsuccess = (e) => (r.result.close(), done(e.target.result.head)));
  }));
  await until("the present mark", async () => (await head()) > 1);
  const now = await head();
  await p.evaluate((n) => new Promise((done) => {
    const r = indexedDB.open("drive", 1);
    r.onsuccess = () => {
      const tx = r.result.transaction("device", "readwrite");
      const s = tx.objectStore("device");
      s.get("current").onsuccess = (e) => s.put({ ...e.target.result, head: n, mark: new Uint8Array([1]) }, "current");
      tx.oncomplete = () => (r.result.close(), done());
    };
  }), now + 5);
  await newFolder(p, "From the older tab");
  if ((await head()) !== now + 5) throw new Error("a tab with an older view took the mark of a later revision away");
  step("a tab with an older view of the vault keeps the later mark of another one");
});
