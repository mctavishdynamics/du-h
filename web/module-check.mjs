// Checks the module that the web app ships. Its pairing code is the one that
// Node computes itself, for keys that the module makes: a page and a native
// device have to show the same code. The service is played here. And it has
// none of the operations that only the fixture scripts use.
//
//   node web/module-check.mjs <a bootstrap record> [path/to/drive_web.wasm]

import { scryptSync } from "node:crypto";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { load, toBase64 } from "./drive.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const record = readFileSync(process.argv[2]);
const wasm = process.argv[3] ?? join(here, "drive_web.wasm");

const request = "0102030405060708090a0b0c0d0e0f10";
let asked;
const http = (head, body) => {
  if (head.method !== "POST" || !head.url.endsWith("/pairings")) throw new Error(head.url);
  asked = JSON.parse(new TextDecoder().decode(body));
  const answer = {
    requestId: request, vaultId: "11".repeat(16), expiresAt: 2_000_000_000,
    bootstrap: toBase64(record), codeVersion: asked.codeVersion,
  };
  return { status: 201, body: new TextEncoder().encode(JSON.stringify(answer)) };
};
const { call } = await load(readFileSync(wasm), { http, sleep() {} });
call({ op: "connect", base: "http://127.0.0.1:1", token: "none" });
const started = performance.now();
const shown = call({ op: "pair", label: "test" }).fingerprint;
const took = performance.now() - started;

const base32 = (bytes) => {
  const bits = [...bytes].map((b) => b.toString(2).padStart(8, "0")).join("");
  const letters = bits.match(/.{5}/g).map((b) => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[parseInt(b, 2)]);
  return letters.slice(0, 20).join("").match(/.{5}/g).join(" ");
};
const codeWith = (anchor) => {
  const parts = [
    anchor, Buffer.from(request, "hex"), Buffer.from(asked.deviceId, "hex"),
    Buffer.from(asked.signingKey, "hex"), Buffer.from(asked.unwrapRecipient, "utf8"),
  ];
  const input = Buffer.concat(parts.flatMap((p) => {
    const length = Buffer.alloc(4);
    length.writeUInt32BE(p.length);
    return [length, p];
  }));
  const cost = { N: 1 << 15, r: 8, p: 1, maxmem: 1 << 26 };
  return base32(scryptSync(input, "drive pairing fingerprint v2", 32, cost));
};
// The trust anchor is 32 bytes somewhere in the record.
let found = false;
for (let at = 0; at + 32 <= record.length && !found; at++) {
  // A length of 32 comes before it.
  if (at > 0 && record[at - 1] === 32) found = codeWith(record.subarray(at, at + 32)) === shown;
}
if (asked.codeVersion !== 2 || !found) {
  console.error(`the browser build shows ${shown}, which is not the code of its request`);
  process.exit(1);
}
for (const op of ["create", "open", "upload", "objects", "restoreTrash", "restoreVersion", "checkpoint"]) {
  let why = "";
  try {
    call({ op });
  } catch (e) {
    why = e.message;
  }
  if (why !== `unknown operation ${op}`) {
    console.error(`the shipped module has the operation ${op}: ${why}`);
    process.exit(1);
  }
}
console.log(`the pairing code of the browser build is right; it took ${Math.round(took)} ms`);
