// A service with several accounts: the console invites, a person without
// storage accepts, names a storage of their own, and closes the account and
// takes that back. A role that ends shows nothing more.
//
//   node test/hosted.mjs <service url> <work folder>

import { agree, browser, choose, field, go, gone, help, home, make, PASS, press, problems, row, see, shot, signIn, step, steps, until, url } from "./lib.mjs";

const as = (p, who) => p.goto(`${process.env.PROVIDER}/as/${who}`);
const refused = /403 |Forbidden|status of 4|\/v1\/(account|admin)/;

make("note.txt", Buffer.from("WEB-PLAINTEXT hosted"));

await steps("hosted-boss", {}, async (boss) => {
  await help("give");
  await as(boss, "boss");
  await boss.goto(`${url}/console`);
  await press(boss, "Sign in");
  // The way back from the provider ends at the console, without a vault.
  await boss.waitForFunction(() => location.pathname === "/console" && document.body.innerText.includes("Accounts and quotas"));
  await see(boss, "There is no account yet.").catch(() => see(boss, "owner"));
  for (const title of ["Storage", "Copies and backups", "Workers and jobs", "Recovery coverage", "Maintenance", "Diagnostics", "Record of changes"]) await see(boss, title);
  await gone(boss, "could not be read");
  await shot(boss, "h1-console");
  await press(boss, "Invite an account");
  await field(boss, "Quota in GiB", "2");
  await press(boss, "Make the code");
  const code = await (await boss.waitForSelector("[data-code]")).evaluate((e) => e.textContent.trim());
  if (!/^drive-account-[0-9a-f]{64}$/.test(code)) throw new Error(`the code is ${code}`);
  await press(boss, "Done");
  await gone(boss, code);
  step("an administrator without a vault made an invitation");

  const { b, p } = await browser("hosted-guest");
  await as(p, "guest");
  await signIn(p);
  await field(p, "Name of this device", "Guest browser");
  await press(p, "Create a new vault");
  await see(p, "An invitation for this service");
  await field(p, "Code of the invitation", `drive-account-${"0".repeat(64)}`);
  await press(p, "Continue");
  await p.waitForSelector(".error");
  await field(p, "Code of the invitation", code);
  await press(p, "Continue");
  await see(p, "The provider alone");
  await shot(p, "h2-provider");
  step("a wrong code opens nothing, the right one does");

  await press(p, "Use a storage of your own");
  await field(p, "Address of the provider", process.env.S3);
  await field(p, "Region", "us-east-1");
  await field(p, "Bucket", "theirs");
  await field(p, "Access key", process.env.S3_ACCESS);
  await field(p, "Secret key", "not the secret");
  await press(p, "Use this storage");
  await see(p, "credentials");
  await field(p, "Secret key", process.env.S3_SECRET);
  await press(p, "Use this storage");
  await see(p, "The provider, with a mirror of yours");
  await shot(p, "h3-mirror");
  await agree(p);
  await press(p, "Continue");
  await field(p, "Unlock passphrase", PASS);
  await field(p, "Repeat it", PASS);
  await press(p, "Create the vault");
  await see(p, "Save the recovery kit");
  await press(p, "Later");
  await see(p, "This folder is empty");
  await choose(p, ["note.txt"]);
  await row(p, "note.txt");
  await go(p, "Storage and copies");
  await see(p, "Your own storage");
  await until("the mirror covers it", async () => {
    await home(p);
    await go(p, "Storage and copies");
    return p.evaluate(() => /Your own storage[^]*Holds everything up to revision/.test(document.body.innerText));
  });
  // The word of the service is not a check.
  await see(p, "Not confirmed by a device yet");
  await shot(p, "h4-copies");
  step("a customer has a mirror, and it is not called checked");

  await go(p, "Settings");
  await see(p, "Account at the service");
  await see(p, "It holds every saved change");
  if (await p.evaluate(() => document.body.innerText.includes("Open the console"))) throw new Error("a customer was offered the console");
  await press(p, "Close it");
  await see(p, "is deleted");
  if (!(await p.$eval(".dialog .btn.danger", (x) => x.disabled))) throw new Error("a closure without a word of the person");
  await (await p.waitForSelector(".dialog input[type=checkbox]")).click();
  await shot(p, "h5-close");
  await press(p, "Close the account");
  await see(p, "The account closes");
  await shot(p, "h6-closing");
  await press(p, "Take it back");
  await gone(p, "The account closes");
  step("a closure names what is lost and is taken back");

  // The page of the console says itself that a customer has no role.
  await p.goto(`${url}/console`);
  await see(p, "This account does not have the administrator role.");
  if (await p.evaluate(() => document.querySelectorAll(".grid").length)) throw new Error("a section shows something without the role");
  await b.close();

  await press(boss, "Refresh");
  await see(boss, "guest");
  await see(boss, "asked to close");
  await press(boss, "Suspend");
  await see(boss, "stores nothing new");
  await press(boss, "Suspend it");
  await press(boss, "Lift the suspension");
  await press(boss, "Lift it");
  await shot(boss, "h7-changed");
  if (await boss.evaluate(() => /note\.txt|theirs|not the secret/.test(document.body.innerText))) throw new Error("the console shows what is private");
  await help("withdraw");
  await press(boss, "Refresh");
  await until("nothing is left to see", () => boss.evaluate(() => !document.querySelector(".grid") && document.body.innerText.includes("does not have the administrator role")));
  step("a role that ends shows nothing more");
  // Firefox writes a line for each answer that refuses, which is meant here.
  const others = problems.filter((x) => !refused.test(x));
  problems.splice(0, problems.length, ...others);
});
