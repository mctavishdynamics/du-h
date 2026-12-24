/** What the page Storage and copies says of the places that hold the vault. */
import { plural, size } from "./format.ts";
import type { Mark } from "./parts";
import type { Placement, Target } from "./store";

/** Whether a place gets new files. An older service names no state. */
export const takesNew = (t: Target) => !t.state || t.state === "active";

/** What a place that gets nothing new is about. */
function stateNote(t: Target): string | undefined {
  if (takesNew(t)) return undefined;
  if (t.state === "read-only") return "It keeps what it has and gets nothing new";
  return t.drain?.done ? "Everything on it is elsewhere now; the operator can retire it" : `It is being emptied: ${t.drain?.why ?? "the service did not look yet"}`;
}

/** The name of a place. That of the storage of an account says nothing. */
export const called = (t: Target) => (t.role === "customer" ? "Your own storage" : t.targetId);

/** What one place holds. */
export function holding(t: Target): string {
  return stateNote(t) ?? (t.partial ? "Holds a part of the files; the others are elsewhere" : t.lag ? `${plural(t.lag, "revision")} behind, ${size(t.pendingBytes)} to copy` : `Holds everything up to revision ${t.covered}`);
}

/** What the owner has to know first about the copies. A problem comes
 *  before a count, and a count is what the service says. */
export function standing(all: Target[], placement?: Placement, hosted = false): { mark: Mark; title: string; text: string } {
  const full = all.filter((t) => !t.lag && !t.failingSince && !t.check?.lost && !t.missing);
  const lost = all.find((t) => t.check?.lost || t.missing);
  const away = all.find((t) => t.failingSince || t.lastError);
  const behind = all.find((t) => t.lag && takesNew(t));
  if (lost) return { mark: "failed", title: `${called(lost)} misses data that no copy has`, text: "Keep every device that still has the files. The details are below." };
  if (away) return { mark: "failed", title: `${called(away)} cannot be reached`, text: full.length ? `${plural(full.length, "other place")} ${full.length === 1 ? "holds" : "hold"} everything. Copying goes on by itself when it answers.` : "Copying goes on by itself when it answers." };
  const goes = all.find((t) => t.drain);
  if (goes) return { mark: goes.drain!.done ? "filled" : "pending", title: `${called(goes)} ${goes.drain!.done ? "can go" : "is being emptied"}`, text: goes.drain!.done ? "Everything on it is elsewhere now. The operator sets its state to retired." : `Do not remove it yet: ${goes.drain!.why ?? "the service did not look yet"}.` };
  all = all.filter((t) => t.state !== "read-only");
  if (placement?.shortObjects && (placement.spread || all.some((t) => t.partial))) return { mark: "pending", title: `${plural(placement.shortObjects, "object")} still ${placement.shortObjects === 1 ? "lacks" : "lack"} a copy`, text: `Each should be at ${plural(placement.copies, "place")}. ${size(placement.shortBytes)} are still to be copied.` };
  if (placement?.spread) return { mark: placement.copies < 2 ? "pending" : "filled", title: placement.copies < 2 ? "There is only one copy of each object" : `Each object is at ${placement.copies} of ${all.length} places`, text: "To get everything back without the service you need every place that holds a part." };
  // The provider is one operator, however many disks it has.
  if (hosted && !all.some((t) => t.role === "customer")) return { mark: "pending", title: "The vault depends on the service alone", text: "Only the provider has the files. In the settings you give it a storage of your own, or take the files along." };
  if (all.length === 1) return { mark: "pending", title: "There is only one copy", text: "If this storage is lost, the files are lost with it. Add a second storage target in the configuration of the service." };
  if (behind) return { mark: "pending", title: `${called(behind)} is catching up`, text: `${plural(behind.lag, "revision")} and ${size(behind.pendingBytes)} are still to be copied.` };
  return { mark: "filled", title: `${all.length} places hold the whole vault`, text: "This is what the service says. A desktop app can check each copy through its own access." };
}

const ROOMS = { data: "files", staging: "unfinished uploads", cache: "previews" };

/** The rooms that the operator set on a disk of the server. */
export const rooms = (t: Target): string[] =>
  (t.quotas ?? []).map((q) => `Room for ${ROOMS[q.kind] ?? q.kind}: ${size(q.usedBytes)} of ${size(q.limitBytes)} used`);

/** What the tests of the provider found, in one line. */
export const provider = (t: Target, when: (ms: number) => string): string =>
  t.report ? `Provider tested ${when(t.report.at * 1000)}: it ${t.report.fit ? "has what the service needs" : "lacks something that the service needs"}` : "Its provider was not tested";

/** The flags of that test, a line each. */
export const flags = (t: Target): string[] =>
  (t.report?.flags ?? []).map((f) => `${{ yes: "Yes", no: "No", untested: "Not tested" }[f.result] ?? f.result}: ${f.name}${f.needed && f.result !== "yes" ? ", which the service needs" : ""}${f.note ? ` (${f.note})` : ""}`);

/** Where the new files of a folder go. */
export function goesTo(r: { own: string[]; targets: string[]; from: string | null }, spread: boolean): string {
  const said = !r.targets.length ? "New files go where the service has room."
    : `New files go to ${r.targets.join(", then ")}${r.from ? `, as the folder ${r.from} says` : ""}.`;
  return spread ? said : `${said} This has no effect now: the service keeps every file at every storage.`;
}
