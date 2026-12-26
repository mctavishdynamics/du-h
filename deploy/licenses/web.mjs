// The licence texts of the packages that the browser client contains: those
// that package-lock.json does not mark as only for development.
//
//   node web.mjs <folder with package-lock.json and node_modules>
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";

const root = process.argv[2];
const { packages } = JSON.parse(readFileSync(join(root, "package-lock.json"), "utf8"));
console.log("\n== Packages and fonts of the browser client");
let missing = false;
for (const [path, p] of Object.entries(packages)) {
  if (!path || p.dev || p.optional) continue;
  const folder = join(root, path);
  const files = readdirSync(folder).filter((f) => /^(licen[cs]e|copying|notice)/i.test(f));
  console.log(`\n${"-".repeat(80)}\n${path.replace(/^.*node_modules\//, "")} ${p.version}, ${p.license}\n`);
  for (const f of files) console.log(readFileSync(join(folder, f), "utf8").trim());
  if (!p.license && !files.length) {
    console.error(`${path} names no licence`);
    missing = true;
  }
}
console.log(`\n${"-".repeat(80)}\n${readFileSync(join(root, "../av/LICENSE.txt"), "utf8").trim()}`);
if (missing) process.exit(1);
