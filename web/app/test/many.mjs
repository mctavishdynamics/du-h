// Many small files, and what must not suffer while they move.
//
//   node test/many.mjs <service url> <work folder>

import { PASS, choose, field, go, gone, home, make, newVault, press, row, see, shot, step, steps, unlock, until, url } from "./lib.mjs";

const MARK = "WEB-PLAINTEXT";

await steps("many", {}, async (p) => {
  // Counts what the page asks its worker for.
  await p.evaluateOnNewDocument(() => {
    window.asked = [];
    const real = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function (m, ...rest) {
      if (m?.t === "call") window.asked.push({ op: m.req.op, at: performance.now() });
      return real.call(this, m, ...rest);
    };
  });
  await newVault(p);

  // Many small files: the page does not read everything again for each.
  const many = Array.from({ length: 100 }, (_, i) => `tiny-${i}.txt`);
  for (const n of many) make(n, `${MARK} ${n}`);
  await p.evaluate(() => {
    window.asked = [];
    window.frames100 = [];
    let last = performance.now();
    (function tick() {
      const now = performance.now();
      if (now - last > 100) window.frames100.push(Math.round(now - last));
      last = now;
      requestAnimationFrame(tick);
    })();
  });
  await choose(p, many);
  await row(p, "tiny-0.txt");
  // A new passphrase stays, whatever the uploads write down meanwhile.
  await go(p, "Settings");
  await press(p, "Change the passphrase");
  await field(p, "Present passphrase", PASS);
  await field(p, "New passphrase", "another good passphrase");
  await field(p, "Repeat it", "another good passphrase");
  await press(p, "Change it");
  await gone(p, "Present passphrase");
  await home(p);
  await until("all small files", () => p.evaluate(() => document.querySelector('.content [role="option"]')?.getAttribute("aria-setsize") === "100" && !document.querySelector(".tray")), 90000);
  const load = await p.evaluate(() => {
    const at = window.asked.filter((x) => x.op === "folder").map((x) => x.at);
    let most = 0;
    for (const a of at) most = Math.max(most, at.filter((b) => b >= a && b < a + 1000).length);
    return { most, folder: at.length, all: window.asked.length, seconds: (at.at(-1) - at[0]) / 1000, frames: window.frames100 };
  });
  step(`100 small files: ${JSON.stringify(load)}`);
  // The last reading may follow the one before it at once.
  if (load.most > 2 || load.folder > load.seconds + 4) throw new Error("the folder is read more than once a second");
  await p.goto(url);
  await unlock(p, "another good passphrase");
  await row(p, "tiny-0.txt");
  step("the new passphrase opens the device after the uploads");

  // A fault while drawing says so.
  await p.evaluate(() => (Array.prototype.reverse = () => { throw new Error("a fault for the test"); }));
  await go(p, "Transfers");
  await see(p, "Something went wrong in this page");
  await shot(p, "46-fault");
});
