// The account session of the browser. The service signs in at the identity
// provider and keeps the session in a cookie that no script can read; the
// page holds only the proof that its requests come from this origin.

export interface ClientConfig {
  issuer: string;
  webSignIn: boolean;
}

export async function clientConfig(): Promise<ClientConfig> {
  const r = await fetch("/v1/client-config");
  if (!r.ok) throw new Error(`the service answered ${r.status}`);
  return r.json();
}

/** The proof of the current session and the number of vaults of the
 *  account, or null when nobody is signed in. */
export async function session(): Promise<{ csrf: string; vaults: number } | null> {
  const r = await fetch("/auth/session", { cache: "no-store" });
  if (r.status === 401) return null;
  if (!r.ok) throw new Error(`the service answered ${r.status}`);
  return r.json();
}

/** Leaves for the identity provider; the way back ends on the first page. The
 *  console asks to go on from there. */
export function signIn(then = "") {
  sessionStorage.removeItem("after-sign-in");
  if (then) sessionStorage.setItem("after-sign-in", then);
  location.assign("/auth/sign-in");
}

export async function signOut(csrf: string) {
  await fetch("/auth/sign-out", { method: "POST", headers: { "drive-csrf": csrf } });
}

/** Where the sign-in was asked for, once. */
export function cameFrom(): string {
  const to = sessionStorage.getItem("after-sign-in") ?? "";
  sessionStorage.removeItem("after-sign-in");
  return to;
}

const WORDS: Record<string, string> = {
  refused: "The identity provider refused the sign-in.",
  mismatch: "The sign-in came back in another browser than it started in. Try again.",
  expired: "The sign-in took too long. Try again.",
  failed: "The service could not finish the sign-in. Its log says why.",
};

/** Why the last sign-in failed, once. */
export function failure(): string {
  const word = new URLSearchParams(location.search).get("signin");
  if (!word) return "";
  history.replaceState(null, "", "/");
  return WORDS[word] ?? "The sign-in failed.";
}
