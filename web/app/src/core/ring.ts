// The secret of this browser that seals its devices in shared folders. The
// unlock passphrase seals the secret, so one unlock opens every folder; the
// page holds it only while it is unlocked.

import type { Core } from "./client";
import { ring } from "./device";

let secret = "";
/** The secret while the browser is unlocked, or nothing. */
export const held = () => secret;
export const drop = () => void (secret = "");

/** The secret sealed with a passphrase, to be kept; nothing when this
 *  browser has no shared folder. */
export async function seal(core: Core, passphrase: string): Promise<string | undefined> {
  if (!secret) {
    if (await ring.get()) throw new Error("the keys of the shared folders are not open yet; try again in a moment");
    return undefined;
  }
  return (await core.call("sealRing", { secret, passphrase })).sealed;
}

/** Opens it with the unlock passphrase; false when there is none. */
export async function open(core: Core, passphrase: string): Promise<boolean> {
  const sealed = await ring.get();
  if (!sealed) return false;
  secret = (await core.call("openRing", { sealed, passphrase })).secret;
  return true;
}

/** Makes the secret for the first shared folder of this browser. */
export async function make(core: Core, passphrase: string) {
  if (await ring.get()) throw new Error("this browser has shared folders already; unlock it first");
  const fresh = [...crypto.getRandomValues(new Uint8Array(32))].map((b) => b.toString(16).padStart(2, "0")).join("");
  await ring.put((await core.call("sealRing", { secret: fresh, passphrase })).sealed);
  secret = fresh;
}

/** The secret has 256 random bits, so its sealing needs no slow key. */
const FAST = 1;
export const withSecret = () => ({ passphrase: secret, workFactor: FAST });

/** A short text for this browser alone, such as the name of a folder. */
export const sealText = async (core: Core, text: string): Promise<string> => (await core.call("sealRing", { secret: text, ...withSecret() })).sealed;
export const openText = async (core: Core, sealed: string): Promise<string> => (await core.call("openRing", { sealed, passphrase: secret })).secret;
