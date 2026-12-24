// A service that answers everything but the history, for more than a day.
//
//   node test/unread.mjs <page url> <work folder>

import { go, gone, home, look, newFolder, newVault, problems, relay, row, see, shot, step, steps, until, url } from "./lib.mjs";

const rules = relay(Number(new URL(url).port), process.env.SERVICE);
/** The worker of the page gets a clock that a test can set back. */
const clock = 'const realNow = Date.now; let back = 0; new BroadcastChannel("clock").onmessage = (e) => ((back = e.data), new BroadcastChannel("clock set").postMessage(back)); Date.now = () => realNow() - back;\n';
const worker = (r) => (/\/assets\/worker.*\.js/.test(r.url) ? { edit: (t) => clock + t } : null);
const setBack = (p, hours) => p.evaluate((ms) => new Promise((done) => {
  new BroadcastChannel("clock set").onmessage = done;
  new BroadcastChannel("clock").postMessage(ms);
}), hours * 3_600_000);

await steps("unread", {}, async (p) => {
  rules.of = worker;
  await newVault(p);
  await newFolder(p, "Known");
  // The head is confirmed at a time that is 25 hours ago.
  await go(p, "Settings");
  // The content index looks at the history too. A look of its own, after the
  // clock is right again, would be an honest check.
  const noIndex = (of) => (r) => (/\/fragments\?/.test(r.url) ? { status: 404 } : of(r));
  let asked = false;
  let wait = true;
  rules.of = noIndex((r) => (/\/head$/.test(r.url) && wait ? ((asked = true), { hang: true }) : null));
  await look(p);
  await until("the question for the head", () => asked);
  await setBack(p, 25);
  wait = false;
  await see(p, "(yesterday)");
  await setBack(p, 0);
  if (await p.$(".banner.security")) throw new Error("a warning although the history was checked");

  // From now on it refuses the history and answers the rest.
  let history = 0;
  rules.of = noIndex((r) => (/\/head$/.test(r.url) ? { status: 500 } : /\/revisions\?/.test(r.url) ? (history++, { status: 500 }) : null));
  await look(p);
  await p.waitForSelector(".banner.security", { visible: true, timeout: 60_000 });
  await see(p, "could not be checked since");
  await see(p, "although the service answers");
  if (!history) throw new Error("the history itself was not asked for when the head failed");
  await shot(p, "u1-unread");
  await home(p);
  await row(p, "Folder Known");
  step("a history that was kept back for a day is a security warning, and the files still show");

  rules.of = () => null;
  await look(p);
  await gone(p, "Security warning");
  await see(p, "could not be checked for a while and was checked now");
  problems.length = 0; // Firefox writes the refused requests to the console.
  step("one good look at the history ended the warning");
});
