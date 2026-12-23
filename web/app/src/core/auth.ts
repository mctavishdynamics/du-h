// Sign-in at the identity provider with the authorization code flow and
// PKCE. The session identifies an account; it never unlocks a vault. The
// token stays in this tab.

export interface ClientConfig {
  issuer: string;
  audience: string;
  clientId: string | null;
  scope: string | null;
}

interface Session {
  token: string;
  refresh?: string;
  expiresAt: number;
}

const KEY = "drive-session";
const FLOW = "drive-sign-in";

export async function clientConfig(): Promise<ClientConfig> {
  const r = await fetch("/v1/client-config");
  if (!r.ok) throw new Error(`the service answered ${r.status}`);
  return r.json();
}

interface Provider {
  authorization_endpoint: string;
  token_endpoint: string;
}

async function provider(issuer: string): Promise<Provider> {
  const r = await fetch(`${issuer.replace(/\/$/, "")}/.well-known/openid-configuration`);
  if (!r.ok) throw new Error(`the identity provider answered ${r.status}`);
  return r.json();
}

const text = (b: Uint8Array) =>
  btoa(String.fromCharCode(...b)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
const random = () => text(crypto.getRandomValues(new Uint8Array(32)));

function claims(token: string): Record<string, any> | null {
  try {
    const part = token.split(".")[1].replace(/-/g, "+").replace(/_/g, "/");
    return JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(part), (c) => c.charCodeAt(0))));
  } catch {
    return null;
  }
}

export function current(): Session | null {
  const s = JSON.parse(sessionStorage.getItem(KEY) ?? "null") as Session | null;
  return s && s.expiresAt > Date.now() + 5000 ? s : null;
}

export function signOut() {
  sessionStorage.removeItem(KEY);
}

/** Leaves for the identity provider and comes back to /callback. */
export async function signIn(c: ClientConfig) {
  if (!c.clientId) throw new Error("this service has no browser sign-in configured");
  const p = await provider(c.issuer);
  const verifier = random();
  const state = random();
  const nonce = random();
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(verifier));
  sessionStorage.setItem(FLOW, JSON.stringify({ verifier, state, nonce }));
  const q = new URLSearchParams({
    response_type: "code",
    client_id: c.clientId,
    redirect_uri: `${location.origin}/callback`,
    scope: c.scope ?? "openid",
    state,
    nonce,
    code_challenge: text(new Uint8Array(digest)),
    code_challenge_method: "S256",
  });
  location.assign(`${p.authorization_endpoint}?${q}`);
}

async function tokens(c: ClientConfig, form: Record<string, string>, nonce?: string) {
  const p = await provider(c.issuer);
  const r = await fetch(p.token_endpoint, {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({ client_id: c.clientId!, ...form }),
  });
  const t = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(t.error_description ?? t.error ?? `the sign-in answered ${r.status}`);
  if (nonce && t.id_token && claims(t.id_token)?.nonce !== nonce)
    throw new Error("the sign-in answer belongs to another request");
  // The service takes the token whose audience it is.
  const fits = [t.access_token, t.id_token].find((x) => {
    const aud = x && claims(x)?.aud;
    return aud === c.audience || (Array.isArray(aud) && aud.includes(c.audience));
  });
  if (!fits) throw new Error("the identity provider gave no session for this service");
  const exp = claims(fits)?.exp;
  const s: Session = {
    token: fits,
    refresh: t.refresh_token ?? form.refresh_token,
    expiresAt: exp ? exp * 1000 : Date.now() + (t.expires_in ?? 300) * 1000,
  };
  sessionStorage.setItem(KEY, JSON.stringify(s));
  return s;
}

/** Finishes a sign-in on /callback. */
export async function finish(c: ClientConfig): Promise<boolean> {
  if (location.pathname !== "/callback") return false;
  const q = new URLSearchParams(location.search);
  const flow = JSON.parse(sessionStorage.getItem(FLOW) ?? "null");
  sessionStorage.removeItem(FLOW);
  history.replaceState(null, "", "/");
  if (q.get("error")) throw new Error(q.get("error_description") ?? q.get("error")!);
  if (!flow || q.get("state") !== flow.state)
    throw new Error("the sign-in answer belongs to another request");
  await tokens(
    c,
    {
      grant_type: "authorization_code",
      code: q.get("code") ?? "",
      redirect_uri: `${location.origin}/callback`,
      code_verifier: flow.verifier,
    },
    flow.nonce,
  );
  return true;
}

/** A fresh token before the old one ends, when the provider allows it. */
export async function renew(c: ClientConfig): Promise<Session | null> {
  const s = JSON.parse(sessionStorage.getItem(KEY) ?? "null") as Session | null;
  if (!s?.refresh) return null;
  try {
    return await tokens(c, { grant_type: "refresh_token", refresh_token: s.refresh });
  } catch {
    return null;
  }
}
