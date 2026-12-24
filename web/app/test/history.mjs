// The service lost the newest revision that this browser verified.
//
//   node test/history.mjs <page url> <work folder>
//
// The caller rolls the service back while the file `asked` is there.

import { existsSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { field, go, gone, home, newVault, PASS, press, problems, row, see, shot, step, steps, until, url, work } from "./lib.mjs";

const rollBack = async () => {
  writeFileSync(join(work, "asked"), "");
  await until("the rolled back service", () => !existsSync(join(work, "asked")), 60_000);
};
const folder = async (p, name) => {
  await home(p);
  await press(p, "New folder");
  await field(p, "Name", name);
  await press(p, "Create");
  await row(p, `Folder ${name}`);
};
const hidden = async (p) => {
  if (await p.$(".frame")) throw new Error("the vault shows while its history needs a decision");
  if (await p.evaluate(() => /Kept|Lost/.test(document.body.innerText))) throw new Error("names of the vault show");
};
const giveUp = async (p) => {
  const words = await p.$eval(".dialog b", (e) => e.textContent);
  const off = () => p.$eval(".dialog .btn.danger", (b) => b.disabled);
  await field(p, "Type", "abandon");
  if (!(await off())) throw new Error("the wrong words are enough");
  await field(p, "Type", words);
  await press(p, "Give it up");
};

await steps("history", {}, async (p) => {
  await newVault(p);
  await folder(p, "Kept");
  await folder(p, "Lost one");
  await until("the saved change", () => p.evaluate(() => !document.querySelector(".saving")));
  // The page is closed while the service loses its end.
  await p.goto("about:blank");
  await rollBack();
  await p.goto(url);
  await field(p, "Unlock passphrase", PASS);
  await press(p, "Unlock");
  await see(p, "The history of this vault lost its end");
  await see(p, "Do not decide in a hurry");
  await hidden(p);
  await shot(p, "h1-lost");
  await press(p, "Look again");
  await until("the second look", () => p.evaluate(() => [...document.querySelectorAll("button")].some((b) => b.textContent === "Look again" && !b.disabled)));
  await see(p, "The history of this vault lost its end");
  await hidden(p);
  const on = await p.waitForSelector('::-p-xpath(//button[starts-with(normalize-space(), "Go on from revision")])');
  await on.click();
  await see(p, "It cannot be taken back.");
  await shot(p, "h2-confirm");
  await giveUp(p);
  // The kit that was never saved is still offered, so nothing was forgotten.
  await see(p, "Save the recovery kit");
  await press(p, "Later");
  await row(p, "Folder Kept");
  if (await p.$('[role="option"][aria-label*="Lost one"]')) throw new Error("the lost folder shows");
  await folder(p, "After it");
  step("a lost end was given up only after its words; nothing of the vault showed before");

  // It happens again while the vault is open.
  await until("the saved change", () => p.evaluate(() => !document.querySelector(".saving")));
  await go(p, "Trash");
  await home(p);
  await rollBack();
  await p.evaluate(() => dispatchEvent(new Event("online")));
  await see(p, "The history of this vault lost its end");
  await hidden(p);
  await (await p.waitForSelector('::-p-xpath(//button[starts-with(normalize-space(), "Go on from revision")])')).click();
  await giveUp(p);
  await see(p, "Unlock it to go on.");
  await field(p, "Unlock passphrase", PASS);
  await press(p, "Unlock");
  await press(p, "Later");
  await row(p, "Folder Kept");
  await gone(p, "Security warning");
  await folder(p, "At last");
  problems.length = 0; // The service was away while it was rolled back.
  step("an open vault left its view at once and went on after the decision");
});
