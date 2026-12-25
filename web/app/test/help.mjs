// The guide for the owner under the Help link: before the sign-in, and in an
// open vault, which stays open beside it.
//
//   node test/help.mjs <service url> <work folder>
//
// DARK=1 asks for a dark page, which gets the same one grey theme.

import { readFileSync } from "node:fs";
import { go, newVault, shot, step, steps, until, url } from "./lib.mjs";

const axe = readFileSync(new URL("../node_modules/axe-core/axe.min.js", import.meta.url), "utf8");
const dark = !!process.env.DARK;

/** Clicks the link and gives the tab that opens. */
async function help(p, where) {
  const link = await p.waitForSelector(`${where} a[href="/help.html"]`, { visible: true });
  const pages = async () => (await p.browser().pages()).length;
  const before = await pages();
  await link.click();
  await until("the tab of the guide", async () => (await pages()) > before);
  const tab = await until("the guide", async () => {
    for (const t of await p.browser().pages()) if (new URL(t.url()).pathname === "/help.html") return t;
  });
  await tab.waitForSelector(".guide h1", { visible: true });
  return tab;
}

await steps(`help${dark ? "-dark" : ""}`, {}, async (p) => {
  await p.goto(url);
  let tab = await help(p, ".brand");
  await tab.setViewport({ width: 1280, height: 800 });
  const page = await tab.evaluate(() => ({
    parts: [...document.querySelectorAll(".guide nav a")].map((a) => a.textContent),
    dead: [...document.querySelectorAll('.guide a[href^="#"]')].filter((a) => !document.getElementById(a.hash.slice(1))).map((a) => a.hash),
    raw: /\*\*|\]\(|```|^#/m.test(document.querySelector(".guide").innerText),
    scripts: document.scripts.length,
    ground: getComputedStyle(document.body).backgroundColor,
    font: document.fonts.check('13px "Inter"'),
  }));
  for (const part of ["First setup", "Once a year: the recovery drill", "I lost all my devices", "The server is lost"])
    if (!page.parts.includes(part)) throw new Error(`no part ${part}: ${page.parts}`);
  if (page.dead.length || page.raw || page.scripts) throw new Error(`the page is not whole: ${JSON.stringify(page)}`);
  if (page.ground !== "rgb(59, 59, 59)") throw new Error(`the page has the wrong theme: ${page.ground}`);
  await tab.evaluate(`${axe}; void 0`);
  const bad = await tab.evaluate(async () => (await axe.run(document, { resultTypes: ["violations"] })).violations.map((v) => `${v.id}: ${v.nodes[0].html}`));
  if (bad.length) throw new Error(`axe: ${bad.join("\n")}`);
  await shot(tab, `90-help${dark ? "-dark" : ""}`);
  await tab.setViewport({ width: 390, height: 844 });
  if (await tab.evaluate(() => document.documentElement.scrollWidth > innerWidth)) throw new Error("the guide is wider than the phone");
  await shot(tab, `91-help-phone${dark ? "-dark" : ""}`);
  await tab.close();
  step("the guide opens before the sign-in, whole, and fits a phone");

  await newVault(p);
  await go(p, "Settings");
  tab = await help(p, ".places");
  await tab.close();
  if (!(await p.$(".frame"))) throw new Error("the vault did not stay open");
  await shot(p, `92-help-link${dark ? "-dark" : ""}`);
  step("an open vault stays open beside the guide");
});
