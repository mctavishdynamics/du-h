import assert from "node:assert/strict";
import { test } from "node:test";
import { flags, goesTo, holding, provider, rooms, standing } from "../../src/ui/copies.ts";

const place = (targetId, more = {}) => ({ targetId, role: "replica", covered: 5, lag: 0, pendingObjects: 0, pendingBytes: 0, lastError: null, failingSince: null, check: null, ...more });
const all = { spread: false, copies: 2, shortObjects: 0, shortBytes: 0 };

test("places that hold everything are counted, and spread objects are not called a whole vault", () => {
  const two = [place("a"), place("b")];
  assert.equal(standing(two, all).title, "2 places hold the whole vault");
  // The answer of an older service has no placement.
  assert.equal(standing(two).title, "2 places hold the whole vault");
  const parts = [place("a", { partial: true, lag: 3 }), place("b", { partial: true, lag: 4 })];
  const spread = standing(parts, { ...all, spread: true });
  assert.deepEqual([spread.mark, spread.title], ["filled", "Each object is at 2 of 2 places"]);
  assert.match(spread.text, /every place that holds a part/);
  assert.equal(standing(parts, { ...all, spread: true, copies: 1 }).mark, "pending");
  assert.match(holding(parts[0]), /Holds a part/);
  assert.equal(holding(two[0]), "Holds everything up to revision 5");
});

test("objects without all their copies come before the good news, a loss before everything", () => {
  const short = { spread: true, copies: 2, shortObjects: 1, shortBytes: 2048 };
  const two = [place("a", { partial: true }), place("b")];
  assert.deepEqual([standing(two, short).mark, standing(two, short).title], ["pending", "1 object still lacks a copy"]);
  assert.equal(standing([place("a", { check: { lost: 1 } }), place("b")], short).mark, "failed");
});

test("a place that goes says when it can, and one that is only read counts as no delay", () => {
  const goes = (done) => place("old", { state: "draining", lag: 2, drain: { done, leftObjects: 0, why: done ? null : "the storage b was not read back since then" } });
  const waits = standing([place("b"), goes(false)], all);
  assert.deepEqual([waits.mark, waits.title], ["pending", "old is being emptied"]);
  assert.match(waits.text, /Do not remove it yet: the storage b/);
  assert.equal(standing([place("b"), goes(true)], all).title, "old can go");
  assert.match(holding(goes(true)), /can retire it/);
  const read = place("r", { state: "read-only", lag: 9, partial: true });
  assert.equal(standing([place("a"), place("b"), read], all).title, "2 places hold the whole vault");
});

test("the storage of a folder says from where it comes and when it has no effect", () => {
  assert.equal(goesTo({ own: [], targets: [], from: null }, true), "New files go where the service has room.");
  assert.equal(goesTo({ own: [], targets: ["b", "a"], from: "/Photos" }, true), "New files go to b, then a, as the folder /Photos says.");
  assert.match(goesTo({ own: ["b"], targets: ["b"], from: null }, false), /no effect now/);
});

test("the rooms on a disk are named in plain words", () => {
  const t = place("disk", { quotas: [{ kind: "cache", usedBytes: 1024, limitBytes: 2048 }, { kind: "staging", usedBytes: 0, limitBytes: 2048 }] });
  assert.deepEqual(rooms(t), ["Room for previews: 1.0 KiB of 2.0 KiB used", "Room for unfinished uploads: 0 B of 2.0 KiB used"]);
  assert.deepEqual(rooms(place("old")), []);
});

test("a provider that was not tested is not called good", () => {
  const when = () => "today";
  assert.equal(provider(place("old"), when), "Its provider was not tested");
  const t = place("b", { report: { at: 1, fit: false, flags: [{ name: "ranges", result: "untested", needed: true, note: "status 500" }, { name: "CORS", result: "no", needed: false }] } });
  assert.match(provider(t, when), /^Provider tested today: it lacks/);
  assert.deepEqual(flags(t), ["Not tested: ranges, which the service needs (status 500)", "No: CORS"]);
});

test("a provider alone is one operator, and a mirror of the customer has a name of its own", () => {
  const disks = [place("a"), place("b")];
  assert.match(standing(disks, all, true).title, /depends on the service alone/);
  assert.equal(standing(disks, all).title, "2 places hold the whole vault");
  const own = place("customer-0011", { role: "customer", lag: 2, pendingBytes: 2048 });
  const behind = standing([...disks, own], all, true);
  assert.deepEqual([behind.mark, behind.title], ["pending", "Your own storage is catching up"]);
  assert.match(behind.text, /2 revisions and 2.0 KiB/);
  const away = standing([...disks, { ...own, failingSince: 1 }], all, true);
  assert.deepEqual([away.mark, away.title], ["failed", "Your own storage cannot be reached"]);
});
