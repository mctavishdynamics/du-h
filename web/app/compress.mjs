// Adds what the PDF reader loads for some files, and writes compressed copies
// beside the built files; the service sends them as they are.

import { cpSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { brotliCompressSync, constants, gzipSync } from "node:zlib";

const dist = new URL("./dist/", import.meta.url).pathname;
// Fonts, character maps and decoders. The name holds the version, because the
// browser keeps these files for good. What runs the scripts of a document
// stays out.
const reader = new URL("./node_modules/pdfjs-dist/", import.meta.url).pathname;
const { version } = JSON.parse(readFileSync(join(reader, "package.json"), "utf8"));
for (const d of ["cmaps", "standard_fonts", "wasm", "iccs"])
  cpSync(join(reader, d), join(dist, `assets/pdf-${version}`, d), { recursive: true, filter: (f) => !/quickjs|nowasm/i.test(f) });

for (const f of readdirSync(dist, { recursive: true })) {
  if (!/\.(m?js|css|wasm|svg|html)$/.test(f)) continue;
  const bytes = readFileSync(join(dist, f));
  const params = { [constants.BROTLI_PARAM_SIZE_HINT]: bytes.length };
  writeFileSync(join(dist, `${f}.br`), brotliCompressSync(bytes, { params }));
  writeFileSync(join(dist, `${f}.gz`), gzipSync(bytes, { level: 9 }));
}
