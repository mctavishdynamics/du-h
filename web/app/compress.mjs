// Writes compressed copies beside the built files; the service sends them as
// they are.

import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { brotliCompressSync, constants, gzipSync } from "node:zlib";

const dist = new URL("./dist/", import.meta.url).pathname;
for (const f of readdirSync(dist, { recursive: true })) {
  if (!/\.(js|css|wasm|svg|html)$/.test(f)) continue;
  const bytes = readFileSync(join(dist, f));
  const params = { [constants.BROTLI_PARAM_SIZE_HINT]: bytes.length };
  writeFileSync(join(dist, `${f}.br`), brotliCompressSync(bytes, { params }));
  writeFileSync(join(dist, `${f}.gz`), gzipSync(bytes, { level: 9 }));
}
