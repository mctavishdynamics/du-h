// The ways in which a request ends without its answer. Nothing here needs a
// browser.

export const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** The service did not answer in time. */
export class Silent extends Error {
  kind = "network";
}
export type Signed = { method: string; url: string; headers: Record<string, string> };

export class Refused extends Error {
  status: number;
  code: string;
  constructor(status: number, code: string, message: string) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

/** No answer came from the service itself. */
export const away = (e: unknown) =>
  e instanceof TypeError ||
  e instanceof Silent ||
  (e instanceof Refused && e.code === "http" && e.status >= 502) ||
  /the service is unreachable/.test((e as Error)?.message ?? "");

export const transient = (e: unknown) => away(e) || (e instanceof Refused && (e.status === 429 || e.status >= 500));
