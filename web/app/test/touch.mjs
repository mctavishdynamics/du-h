// A phone: a coarse pointer and a narrow window. Several items by taps.
//
//   node test/touch.mjs <service url> <work folder>

import { choice, drop, newVault, offered, press, row, see, shot, sleep, step, steps, until } from "./lib.mjs";

const MARK = "WEB-PLAINTEXT";
await steps("touch", { "ui.primaryPointerCapabilities": 1, "ui.allPointerCapabilities": 1 }, async (p) => {
  await p.setViewport({ width: 390, height: 844 });
  await newVault(p);
  await drop(p, { "Folder/in.txt": `${MARK} in`, "a.txt": `${MARK} a`, "b.txt": `${MARK} b`, "c.txt": `${MARK} c` });
  await row(p, "c.txt");
  await until("the uploads", async () => !(await p.$(".tray")));
  await press(p, "Actions for a.txt");
  await choice(p, "Select");
  await see(p, "1 item selected");
  await sleep(200);
  await (await row(p, "b.txt")).click();
  await see(p, "2 items selected");
  await shot(p, "80-touch-select");
  // A file that arrives while the menu is open leaves its items alone.
  await press(p, "Actions");
  await until("the open menu", () => offered(p, "Move to trash"));
  const items = await p.$$('[role="menuitem"]');
  await drop(p, { "d.txt": `${MARK} d` });
  await row(p, "d.txt");
  for (const i of items) if (!(await i.evaluate((e) => e.isConnected))) throw new Error("an open menu was drawn anew");
  await choice(p, "Move to trash");
  await see(p, "2 items are in the trash.");
  const left = await p.$$eval('[role="option"]', (l) => l.length);
  if (left !== 3 || (await p.$(".picking"))) throw new Error(`${left} items are left`);
  await press(p, "Actions for c.txt");
  await choice(p, "Select");
  await see(p, "1 item selected");
  await p.evaluate(() => history.back());
  await until("Back ends the selection", async () => !(await p.$(".picking")));
  await press(p, "Show as list");
  await p.waitForSelector(".content .item");
  await shot(p, "81-touch-list");
  await press(p, "Show as grid");
  await p.waitForSelector(".content .tile");
  await sleep(300);
  await shot(p, "81-touch-grid");
  if (await p.evaluate(() => document.documentElement.scrollWidth > innerWidth)) throw new Error("wider than the phone");
  step("two files were selected with taps and trashed together; Back ends a selection");
});
