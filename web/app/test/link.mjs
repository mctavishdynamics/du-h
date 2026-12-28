// The server downloads a link that the person gives it. The page puts what
// has arrived into the vault, also what arrived while it was locked. The
// caller starts the fetcher and has the website.
//
//   node test/link.mjs <page url> <work folder>

import { button, field, go, gone, help, look, menu, newVault, offered, pick, press, row, see, shot, step, steps, unlock, until } from "./lib.mjs";

const SITE = process.env.SITE;
const ask = async (p, link) => {
  await menu(p, "Upload", "From a link");
  await field(p, "Link to a file", link);
  await press(p, "Look at the link");
};
// The folder behind the dialog has a Download, too.
const start = async (p) => {
  await button(p, "Download");
  await (await p.waitForSelector(".dialog .btn.primary:enabled")).click();
};

await steps("link", {}, async (p) => {
  await newVault(p);
  await press(p, "Upload");
  await until("the menu", () => offered(p, "Files"));
  if (await offered(p, "From a link")) throw new Error("a server without a fetcher offers a link");
  await p.keyboard.press("Escape");
  step("a server without a fetcher offers nothing");

  await help("start");
  await look(p);
  await button(p, "From a link");
  await menu(p, "Upload", "From a link");
  await see(p, "Whoever controls the server can see the link");
  await shot(p, "link-ask");
  await press(p, "Cancel");
  await ask(p, `${SITE}/none`);
  await see(p, "The website has no file at this link");
  await press(p, "Cancel");
  step("the form says what the server sees, and what is wrong with a link");

  await ask(p, `${SITE}/get/harbour.zip`);
  await see(p, "2 files, 44 B, in a new folder");
  await see(p, "Left out: 1 with a name or a place that is not safe.");
  await shot(p, "link-zip");
  await press(p, "Keep the ZIP file");
  await button(p, "Download");
  await press(p, "Unzip it");
  await press(p, "Download and unzip");
  await see(p, "You can close this page meanwhile.");
  await row(p, "Folder Harbour");
  await pick(p, "Folder Harbour");
  await row(p, "plan.txt");
  await row(p, "Folder photos");
  step("a ZIP file becomes a folder");

  await go(p, "Transfers");
  await gone(p, "Downloaded by the server");
  await go(p, "Files");
  await ask(p, `${SITE}/get/slow.bin`);
  await field(p, "Name", "kept.bin");
  await start(p);
  await go(p, "Transfers");
  await see(p, "The server downloads it");
  await until("it moves", () => p.$eval(".job .progress", (e) => +e.ariaValueNow > 0));
  await shot(p, "link-transfers");
  await press(p, "Lock");
  await new Promise((r) => setTimeout(r, 12_000));
  await unlock(p);
  // It goes where the person was when they asked.
  await go(p, "Files");
  await pick(p, "Folder Harbour");
  await row(p, "kept.bin");
  step("the server goes on behind a locked vault");

  await ask(p, `${SITE}/get/slow.bin`);
  await start(p);
  await go(p, "Transfers");
  await see(p, "The server downloads it");
  await press(p, "Cancel slow.bin");
  await gone(p, "Downloaded by the server");
  step("a cancel ends it");

  await go(p, "Files");
  await ask(p, `${SITE}/get/harbour.zip`);
  await press(p, "Keep the ZIP file");
  await start(p);
  await row(p, "harbour.zip");
  await pick(p, "harbour.zip");
  await button(p, "Unzip…");
  await shot(p, "unzip-panel");
  await press(p, "Unzip…");
  await see(p, "the server gets the key of this one file");
  await shot(p, "unzip-ask");
  await press(p, "Let the server read it");
  await see(p, "2 files, 44 B, in a new folder. The ZIP file stays.");
  await field(p, "Name of the new folder", "Again");
  await shot(p, "unzip-found");
  await press(p, "Unzip");
  await see(p, "The server unzips Again.");
  await row(p, "Folder Again");
  await row(p, "harbour.zip");
  await pick(p, "Folder Again");
  await row(p, "plan.txt");
  step("a ZIP file of the vault becomes a folder beside it");
});
