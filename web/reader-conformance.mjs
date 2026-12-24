// Runs every case of fixtures/manifest.json through the browser reader: the
// WebAssembly build reading the same objects with the same kit. A browser
// has no output folder, so each case is checked for what a reader without
// one must find:
//
// - the exit code that its findings and its version reads give equals the
//   case's, except that destination outcomes (30, 31) expect a clean read;
// - inspect and list judge history only, as the standalone reader does;
//   verify and restore also read every selected version in full;
// - a restore of current versions gives the exact digests of the case;
// - each snapshot is verified against the replay, with the same phrase.
//
//   node web/reader-conformance.mjs [fixtures-dir] [drive_web.wasm]

import { readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { load, toBase64 } from "./drive.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const fixtures = process.argv[2] ?? join(here, "../fixtures");
const wasmPath =
  process.argv[3] ?? join(here, "../target/wasm/wasm32-unknown-unknown/release/drive_web.wasm");
const { call } = await load(readFileSync(wasmPath));

const EXIT = {
  usage: 2,
  "wrong-key": 10,
  "insufficient-access": 11,
  "unsupported-format": 12,
  "missing-objects": 20,
  "missing-revision": 21,
  "damaged-ciphertext": 22,
  "conflicting-histories": 23,
};

function objectsOf(root) {
  const out = {};
  const walk = (dir) => {
    for (const name of readdirSync(dir)) {
      const path = join(dir, name);
      const st = statSync(path, { throwIfNoEntry: false });
      if (!st) continue;
      if (st.isDirectory()) walk(path);
      else if (st.isFile()) out[relative(root, path).split("\\").join("/")] = toBase64(readFileSync(path));
    }
  };
  walk(root);
  return out;
}

function flags(args) {
  const f = { sources: [] };
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    const next = () => args[++i];
    switch (a) {
      case "--key-file": f.kit = next(); break;
      case "--passphrase-file": f.passphrase = next(); break;
      case "--source": f.sources.push(next()); break;
      case "--branch": f.branch = next(); break;
      case "--revision": f.revision = Number(next()); break;
      case "--from-snapshot": f.fromSnapshot = Number(next()); break;
      case "--checkpoint": f.checkpoint = next(); break;
      case "--path": f.path = next(); break;
      case "--output": next(); break;
      case "--collision": next(); break;
      case "--version": f.version = Number(next()); break;
      default: f[a.replace(/^--/, "")] = true;
    }
  }
  return f;
}

function underPath(file, path) {
  if (!path || path === "/") return true;
  const p = path.replace(/\/+$/, "");
  return file === p || file.startsWith(p + "/");
}

function runCase(c) {
  const f = flags(c.args);
  const at = (p) => join(fixtures, p);
  const req = {
    op: "read",
    kit: readFileSync(at(f.kit), "utf8"),
    sources: f.sources.map((s) => ({ location: s, objects: objectsOf(at(s)) })),
    includeSystem: !!f["include-system"],
  };
  if (f.passphrase) req.passphrase = readFileSync(at(f.passphrase), "utf8").split(/\r?\n/)[0];
  if (f.branch) req.branch = f.branch;
  if (f.revision) req.revision = f.revision;
  if (f.fromSnapshot) req.fromSnapshot = f.fromSnapshot;
  if (f.checkpoint) req.checkpoint = toBase64(readFileSync(at(f.checkpoint)));
  const r = call(req);

  const codes = r.findings.map((x) => EXIT[x.finding]);
  const reads = c.command === "restore" || c.command === "verify";
  const selected = r.files.filter(
    (v) =>
      underPath(v.path, f.path) &&
      (c.command !== "restore" || f["include-trash"] || f.path || !v.trashed) &&
      (!f["current-only"] || v.current) &&
      (f.version === undefined || v.revision === f.version),
  );
  // An entry of the trash needs the option for the trash.
  if (c.command === "restore" && f.path && !f["include-trash"] && selected.length && selected.every((v) => v.trashed))
    codes.push(EXIT.usage);
  // The commands refuse a version that the file does not have, or no file.
  if (f.version !== undefined && (!f.path || !selected.length)) codes.push(EXIT.usage);
  if (reads) for (const v of selected) if (v.error) codes.push(EXIT[v.error.finding]);
  const got = codes.length ? Math.min(...codes) : 0;
  const want = c.expect.exit >= 30 ? 0 : c.expect.exit;
  const problems = [...r.findings.map((x) => `${x.finding}: ${x.message}`), ...selected.filter((v) => v.error).map((v) => `${v.path}: ${v.error.message}`)];
  if (got !== want) return `exit ${got}, expected ${want}\n    ${problems.join("\n    ")}`;

  // Snapshots: the browser reader verifies them against its replay too.
  const said = c.expect.stdoutContains;
  if (said && said.startsWith("snapshot of revision")) {
    if (!(r.snapshots ?? []).some((l) => l.includes(said)))
      return `no snapshot line contains ${JSON.stringify(said)}: ${JSON.stringify(r.snapshots)}`;
  }

  // Current versions with plain names: the exact digests of the case.
  const plainNames = !f["windows-names"] && !f.path && !f.version;
  if (c.command === "restore" && f["current-only"] && plainNames && c.expect.files) {
    const mine = {};
    for (const v of selected) if (!v.trashed) mine[v.path.replace(/^\//, "")] = v.digest;
    const theirs = Object.fromEntries(
      Object.entries(c.expect.files).filter(([k]) => k !== "restore-name-map.json"),
    );
    const a = JSON.stringify(Object.entries(mine).sort());
    const b = JSON.stringify(Object.entries(theirs).sort());
    if (a !== b) return `files ${a}, expected ${b}`;
  }
  return null;
}

const manifest = JSON.parse(readFileSync(join(fixtures, "manifest.json"), "utf8"));
let failed = 0;
for (const c of manifest.cases) {
  let err;
  try {
    err = runCase(c);
  } catch (e) {
    err = `${e.kind ?? "error"}: ${e.message}`;
  }
  if (err) failed++;
  console.log(`${err ? "FAIL" : "ok  "} ${c.name}${err ? `: ${err}` : ""}`);
}
console.log(`${manifest.cases.length - failed} of ${manifest.cases.length} cases pass in the browser reader`);
process.exit(failed ? 1 : 0);
