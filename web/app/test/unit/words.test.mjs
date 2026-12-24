import assert from "node:assert/strict";
import { test } from "node:test";
import { NEEDS_YOU, Refused, transient } from "../../src/core/fault.ts";
import { left, plain, size } from "../../src/ui/format.ts";

test("messages lose their technical lead, and sizes stay short", () => {
  assert.equal(plain(new Error("the service refused: staleHead: another device was first")), "Another device was first");
  assert.equal(plain(new Error("no answer from the service")), "No answer from the service");
  assert.deepEqual([0, 1023, 1536, 200 * 1024, 5 * 1024 ** 4, 1024 ** 4 - 3e6].map(size), ["0 B", "1023 B", "1.5 KiB", "200 KiB", "5.0 TiB", "1.0 TiB"]);
  assert.deepEqual([0, 30, 600, 7200].map(left), ["", "30 s left", "10 min left", "2.0 h left"]);
});

test("a refusal says what to do, whichever way it came, and none that needs a person is tried again", () => {
  for (const code of [...NEEDS_YOU, "transferBusy", "lengthRequired"]) {
    const direct = plain(new Refused(409, code, "words for a log"));
    assert.equal(direct, plain(new Error(`the service refused: ${code}: words for a log`)));
    assert.doesNotMatch(direct, new RegExp(`${code}|words for a log`));
  }
  assert.equal(transient(new Refused(507, "storageFull", "")), false);
  assert.equal(transient(new Refused(503, "transferBusy", "")), true);
  assert.equal(plain(new Error("the service refused: other: a new reason")), "A new reason");
});
