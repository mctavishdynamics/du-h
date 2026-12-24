// Writes the browser-written fixtures: a vault that the browser build of the
// client core creates, changes and verifies, stored as plain objects, and
// the reader cases for it, appended to manifest.json. Every reader must
// restore it exactly as it restores the native fixtures.
//
//   node web/browser-fixtures.mjs <fixtures-dir> [path/to/drive_web.wasm]
//
// The module is built with the feature `fixtures`; see make-fixtures.sh.
//
// Run it after drive-fixtures, which writes manifest.json anew.

import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { load, toBase64, fromBase64 } from "./drive.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const fixtures = process.argv[2];
if (!fixtures) {
  console.error("usage: node web/browser-fixtures.mjs <fixtures-dir> [drive_web.wasm]");
  process.exit(2);
}
const wasmPath =
  process.argv[3] ?? join(here, "../target/wasm-fixtures/wasm32-unknown-unknown/release/drive_web.wasm");
const drive = await load(readFileSync(wasmPath));
const { call } = drive;

// Deterministic content, so that expectations do not depend on the run.
function bytesOf(seed, length) {
  const out = new Uint8Array(length);
  let x = seed >>> 0 || 1;
  for (let i = 0; i < length; i++) {
    x ^= x << 13;
    x ^= x >>> 17;
    x ^= x << 5;
    out[i] = x & 0xff;
  }
  return out;
}
const text = (s) => new TextEncoder().encode(s);
const b3 = (data) => call({ op: "blake3", data: toBase64(data) }).digest;
// Whole seconds in nanoseconds are exact in a double.
const mtime = (n) => (1_700_000_000 + n) * 1e9;

// Small segments and windows, so that the photo has several of each.
call({ op: "create", label: "browser writer", location: "browser-store", segmentBytes: 16384, windowBytes: 4096 });
const kitText = call({ op: "exportKit", workFactor: 10 }).text;
call({ op: "verifyKit", kit: kitText });

const photo = bytesOf(7, 40_000);
const cafe = text("Notes from the café, written in a browser.\n");
const todo1 = text("- buy film\n");
const todo2 = text("- buy film\n- develop the roll\n");
const entry = (path, data, t) =>
  data === null
    ? { path, dir: true, mtimeNs: mtime(t) }
    : { path, data: toBase64(data), mtimeNs: mtime(t) };

call({
  op: "upload",
  dest: "/",
  entries: [
    entry("Camera", null, 1),
    entry("Camera/IMG_0001.jpg", photo, 2),
    // An NFC name with non-ASCII letters.
    entry("Camera/Ünïcödé café.txt", cafe, 3),
    entry("Camera/empty.txt", new Uint8Array(0), 4),
    entry("Notes", null, 5),
    entry("Notes/todo.md", todo1, 6),
  ],
});
const firstTodo = call({ op: "status" }).head;
call({ op: "upload", dest: "/Notes", entries: [entry("todo.md", todo2, 7)] });
call({ op: "rename", path: "/Camera/IMG_0001.jpg", newName: "beach.jpg" });
call({ op: "mkdir", path: "/Archive" });
call({ op: "move", path: "/Notes/todo.md", folder: "/Archive" });
call({ op: "trash", path: "/Camera/Ünïcödé café.txt" });
const status = call({ op: "status" });
if (status.recovery !== "recovery-ready") throw new Error(`recovery is ${status.recovery}`);

// The store, as plain objects.
const dir = join(fixtures, "archives", "browser-history");
rmSync(dir, { recursive: true, force: true });
const objects = call({ op: "objects" });
for (const [key, b64] of Object.entries(objects)) {
  const path = join(dir, "store", key);
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, fromBase64(b64));
}
writeFileSync(join(dir, "vault.kit"), kitText);
writeFileSync(join(dir, "head.txt"), `${status.head} ${status.headDigest}\n`);

// The browser reader must read its own archive back.
const read = call({ op: "read", kit: kitText, objects });
for (const f of read.files) if (f.error) throw new Error(`${f.path}: ${f.error.message}`);

const current = {
  "Archive/todo.md": b3(todo2),
  "Camera/beach.jpg": b3(photo),
  "Camera/empty.txt": b3(new Uint8Array(0)),
};
const args = ["--key-file", "archives/browser-history/vault.kit", "--source", "archives/browser-history/store"];
const cases = [
  {
    name: "browser-restore-all",
    description: "A vault written by the browser build: every file, retained version and trashed file restores with exact bytes.",
    command: "restore",
    args: [...args, "--output", "{output}", "--include-trash"],
    expect: {
      exit: 0,
      files: {
        ...current,
        [`Archive/todo (rev ${firstTodo}).md`]: b3(todo1),
        "Restored trash/Ünïcödé café.txt": b3(cafe),
        "restore-name-map.json": null,
      },
    },
  },
  {
    name: "browser-restore-current-only",
    description: "Current versions of a browser-written vault, without trash.",
    command: "restore",
    args: [...args, "--output", "{output}", "--current-only"],
    expect: { exit: 0, files: current },
  },
  {
    name: "browser-verify-full",
    description: "Every byte of a browser-written vault authenticates.",
    command: "verify",
    args: [...args, "--full"],
    expect: { exit: 0 },
  },
  {
    name: "browser-list",
    description: "The catalog of a browser-written vault lists without fetching originals.",
    command: "list",
    args,
    expect: { exit: 0, stdoutContains: "beach.jpg" },
  },
];

const manifestPath = join(fixtures, "manifest.json");
const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
manifest.cases = manifest.cases.filter((c) => !c.name.startsWith("browser-")).concat(cases);
writeFileSync(manifestPath, JSON.stringify(manifest, null, 2) + "\n");
console.log(`wrote archives/browser-history (${Object.keys(objects).length} objects, head ${status.head}) and ${cases.length} cases`);
