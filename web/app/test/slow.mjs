// A very slow connection, and one that goes silent.
//
//   node test/slow.mjs <page url> <work folder>
//
// SERVICE is the address of the service itself.

import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { choose, downloads, go, home, make, newVault, pattern, pick, press, problems, relay, row, says, see, step, steps, until, url } from "./lib.mjs";

const rules = relay(Number(new URL(url).port), process.env.SERVICE);
const MARK = "WEB-PLAINTEXT";

await steps("slow", {}, async (p) => {
  await newVault(p);
  // One part of 8 MiB takes 70 s at this rate, longer than the player and
  // the download list wait for a page that says nothing.
  const slow = pattern(8 * 1024 * 1024, MARK);
  make("slow.bin", slow);
  await choose(p, ["slow.bin"]);
  await row(p, "slow.bin");
  let held = 0;
  let quiet = true;
  rules.of = (r) => {
    if (r.method === "GET" && /\/objects\//.test(r.url)) return { rate: 120_000 };
    if (r.method === "PUT" && /\/segments\//.test(r.url) && quiet) return (held++, { hang: true });
    return null;
  };
  await pick(p, "slow.bin");
  await press(p, "Actions");
  await (await p.waitForSelector('::-p-xpath(//*[@role="menuitem"][normalize-space()="Download"])', { visible: true })).click();
  // The parts of a download come from the page, so leaving it asks first.
  await go(p, "Transfers");
  await see(p, "In progress");
  const asks = () => p.evaluate(() => !dispatchEvent(new Event("beforeunload", { cancelable: true })));
  if (!(await asks())) throw new Error("the tab closes during a download without a question");
  await home(p);
  // Meanwhile the service takes a segment and never answers.
  make("held.txt", `${MARK} held`);
  await choose(p, ["held.txt"]);
  await go(p, "Transfers");
  await until("a held segment", () => held);
  const since = Date.now();
  await says(p, "held.txt", "Waiting for network", 70000);
  if (Date.now() - since < 40000) throw new Error("the segment was not given the time to answer");
  quiet = false;
  await says(p, "held.txt", "Complete", 40000);
  step("an upload whose segment got no answer tried again and is complete");
  await says(p, "slow.bin", "Complete", 90000);
  const got = join(downloads, "slow.bin");
  await until("the file", () => existsSync(got) && readFileSync(got).length === slow.length);
  if (!readFileSync(got).equals(slow)) throw new Error("the download differs");
  problems.length = 0;
  step("a part that took more than a minute arrived whole");
});
