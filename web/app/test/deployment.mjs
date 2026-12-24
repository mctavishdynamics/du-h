// How a vault is deployed: one that a desktop made without a choice asks for
// it in the browser of an owner, and nothing is kept without consent.
//
//   node test/deployment.mjs <service url> <work folder>

import { agree, askToJoin, codeOf, field, go, gone, help, PASS, press, see, shot, signIn, step, steps } from "./lib.mjs";

const off = (p, name) => p.$$eval(".dialog button", (l, n) => l.find((b) => b.textContent.trim() === n).disabled, name);
await steps("deployment", {}, async (p) => {
  await help("make");
  await signIn(p);
  await help(`approve ${await askToJoin(p, "Owner browser")}`);
  await field(p, "Unlock passphrase", PASS);
  await field(p, "Repeat it", PASS);
  await press(p, "Open the vault");
  await go(p, "Only one owner device");
  await press(p, "Make this one an owner");
  await help(`own ${await codeOf(p)}`);
  await see(p, "This browser owns the vault now, too.");
  await go(p, "Storage and copies");
  await see(p, "Choose how this vault is deployed");
  await see(p, "Recovery depends on whoever runs this service");
  await shot(p, "d1-waits");
  await press(p, "Choose");
  await see(p, "Losing the only disk loses the only copy");
  // Only what the storage of the service is can be chosen.
  if (await p.evaluate(() => document.querySelector(".dialog").innerText.includes("A bucket that you control"))) throw new Error("a bucket was offered where there is none");
  if (!(await off(p, "Save"))) throw new Error("the choice could be kept without consent");
  await agree(p);
  await shot(p, "d2-choice");
  await press(p, "Save");
  await gone(p, "Choose how this vault is deployed");
  await see(p, "The disk of the server");
  await shot(p, "d3-chosen");
  await help("chosen");
  step("an older vault asked for its deployment, and every device knows the choice");
});
