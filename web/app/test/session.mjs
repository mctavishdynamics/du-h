// What happens around an open vault: a time without input, an account
// session that ends, a device that asks, and an error that stays.
//
//   node test/session.mjs <page url> <work folder>
//
// SERVICE is the address of the service itself.

import { browser, button, choose, drop, field, go, gone, home, make, newVault, pattern, pick, press, problems, relay, row, says, see, shot, signIn, sleep, step, steps, unlock, until, url } from "./lib.mjs";

const rules = relay(Number(new URL(url).port), process.env.SERVICE);
const MARK = "WEB-PLAINTEXT";
await steps("session", {}, async (p) => {
  await p.evaluateOnNewDocument(() => {
    const real = Date.now;
    window.ahead = 0;
    Date.now = () => real() + window.ahead;
  });
  await newVault(p);

  // An error stays; something else goes by itself.
  make("note.txt", `${MARK} note`);
  await choose(p, ["note.txt"]);
  await row(p, "note.txt");
  rules.of = (r) => (r.url.endsWith("/commits") ? { status: 403 } : null);
  await pick(p, "note.txt");
  await p.keyboard.press("Delete");
  await until("the error", () => p.$(".toast.bad"));
  rules.of = () => null;
  await p.mouse.move(5, 5);
  await sleep(10_000);
  if (!(await p.$(".toast.bad"))) throw new Error("an error went away by itself");
  if (!(await p.$eval('[role="alert"].sr', (e) => e.textContent))) throw new Error("the error is not announced");
  await shot(p, "90-error");
  await press(p, "Close the message");
  await until("the closed message", async () => !(await p.$(".toast.bad")));
  problems.length = 0;
  step("an error stayed for ten seconds and closed on request");

  // The first of two files fails after the second is complete, and is said.
  let first = "";
  let released = false;
  rules.of = (r) => {
    if (r.method !== "PUT") return null;
    first ||= r.url;
    return r.url !== first ? null : released ? { status: 403 } : { hang: true };
  };
  await drop(p, { "left.txt": `${MARK} left`, "right.txt": `${MARK} right` });
  const heard = (end) => p.evaluate((e) => [...document.querySelectorAll('[aria-live="polite"]')].map((x) => x.textContent).find((x) => x.includes(e)), end);
  const good = (await until("the end of one file", () => heard("the upload is complete"))).split(":")[0];
  released = true;
  const bad = (await until("the announced failure", () => heard("the upload failed"))).split(":")[0];
  if (new Set([good, bad]).size !== 2) throw new Error(`${good} is said to be complete and to have failed`);
  rules.of = () => null;
  problems.length = 0;
  step("a file that failed last was announced after the one that was complete");

  // A new device asks while the owner looks at files.
  const second = await browser("second");
  try {
    await signIn(second.p);
    await field(second.p, "Name of this device", "Second");
    await press(second.p, "Join an existing vault");
    await press(second.p, "Show the code");
    await second.p.waitForSelector(".code");
    const from = Date.now();
    await p.waitForFunction(() => document.body.innerText.includes("A new device asks") && [...document.querySelectorAll(".foot button")].some((b) => b.textContent.startsWith("A device asks to join")), { timeout: 35_000 });
    await shot(p, "91-device-asks");
    await press(p, "Show the request");
    await press(p, "Reject");
    await until("no request", async () => !(await p.evaluate(() => document.querySelector(".foot").textContent.includes("A device asks to join"))));
    step(`the request of a new device showed after ${Date.now() - from} ms`);
  } finally {
    await second.b.close();
  }

  // The session ends during an upload; the vault stays open.
  await go(p, "Transfers");
  await p.select("select", "1048576");
  await home(p);
  make("long.bin", pattern(24 << 20, MARK));
  await choose(p, ["long.bin"]);
  await go(p, "Transfers");
  await says(p, "long.bin", "Transferring");
  await p.evaluate(async () => {
    const { csrf } = await (await fetch("/auth/session")).json();
    await fetch("/auth/sign-out", { method: "POST", headers: { "drive-csrf": csrf } });
  });
  await see(p, "The account session ended.");
  await shot(p, "92-session-ended");
  const opened = new Promise((r) => p.browser().once("targetcreated", r));
  await press(p, "Sign in again");
  const tab = await (await opened).page();
  await tab.waitForFunction(() => /You are signed in|Sign in/.test(document.body?.innerText ?? ""), { timeout: 15000 });
  await see(tab, "You are signed in");
  await shot(tab, "93-signed-in");
  await tab.close();
  await p.bringToFront();
  await gone(p, "The account session ended.");
  await p.select("select", "0");
  await says(p, "long.bin", "Complete", 60000);
  problems.length = 0;
  step("the account signed in again beside the open vault, and the upload went on");

  // An hour without input locks, and not while something moves.
  await p.select("select", "1048576");
  await home(p);
  make("last.bin", pattern(20 << 20, MARK));
  await choose(p, ["last.bin"]);
  await go(p, "Transfers");
  await says(p, "last.bin", "Transferring");
  await p.evaluate(() => (window.ahead += 61 * 60_000));
  await sleep(6000);
  if (!(await p.$(".frame"))) throw new Error("the vault locked during an upload");
  await until("the lock after the upload", async () => !(await p.$(".frame")), 60000);
  await see(p, "Locked after 1 hour without input.");
  await shot(p, "94-locked");
  await unlock(p);
  await row(p, "last.bin");
  await go(p, "Settings");
  await p.select('select[aria-label="Lock after"]', "0");
  await p.evaluate(() => (window.ahead += 600 * 60_000));
  await sleep(6000);
  if (!(await p.$(".frame"))) throw new Error("Never locks");
  step("an hour without input locked the vault once the upload had ended");
});
