// Which vault this page shows. The page of the own files shows each shared
// folder in a frame of the same page, with keys, a worker and a queue of its
// own; only the address says which one it is.

/** The vault of the shared folder in this frame; empty in the page itself. */
export const SHARED: string =
  typeof window === "undefined" || window.parent === window ? "" : (/^[0-9a-f]{32}$/.exec(new URLSearchParams(location.search).get("shared") ?? "")?.[0] ?? "");

/** A name of what a browser keeps, apart for each vault. */
export const named = (name: string, vault = SHARED) => (vault ? `${name}-${vault}` : name);
