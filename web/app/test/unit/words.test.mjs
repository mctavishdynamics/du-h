import assert from "node:assert/strict";
import { test } from "node:test";
import { left, plain, size } from "../../src/ui/format.ts";

test("messages lose their technical lead, and sizes stay short", () => {
  assert.equal(plain(new Error("the service refused: staleHead: another device was first")), "Another device was first");
  assert.equal(plain(new Error("no answer from the service")), "No answer from the service");
  assert.deepEqual([0, 1023, 1536, 200 * 1024, 5 * 1024 ** 4, 1024 ** 4 - 3e6].map(size), ["0 B", "1023 B", "1.5 KiB", "200 KiB", "5.0 TiB", "1.0 TiB"]);
  assert.deepEqual([0, 30, 600, 7200].map(left), ["", "30 s left", "10 min left", "2.0 h left"]);
});
