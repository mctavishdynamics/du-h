// The ways in which a request ends without its answer. Nothing here needs a
// browser.

export const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** The service did not answer in time. */
export class Silent extends Error {
  kind = "network";
}
/** What a refusal of the service means for the person, where its own words
 *  are for a log. */
const WORDS: Record<string, string> = {
  quotaExceeded: "The vault is full. Storage and copies shows what a cleanup frees.",
  storageFull: "The storage of the service is nearly full. Its operator has to make room; what was sent is kept.",
  stagingFull: "The service has no room for more unfinished uploads now. It goes on when others have ended.",
  cacheFull: "The service has no room for more previews. The file itself is not affected.",
  transferBusy: "The service is busy with other transfers. Try again in a moment.",
  lengthRequired: "Something between this browser and the service changed the upload. Try another connection.",
  accountSuspended: "The administrator of the service suspended this account. You read, download and export as before; nothing new is stored.",
  accountClosing: "This account is being closed, so nothing new is stored. In the settings you can take that back.",
  ownerStorageClosed: "The storage of this folder takes nothing new now. Ask the owner of the folder.",
  accountDenied: "This account has no storage at the service. An administrator can give you a code for it.",
  noConverter: "This server does not convert videos.",
  converterBusy: "The server converts as many videos as it can now. Try again later.",
  noFetcher: "This server does not download from the web.",
  fetcherBusy: "The server downloads as much as it can now. Try again later.",
  linkSlow: "The website takes too long to answer. Try again later.",
  fetchTaken: "Another device is saving this download now.",
  conversionFailed: "The server cannot convert this video.",
  notHosted: "This service has one owner and takes no further accounts.",
  vaultsChanged: "The account has other vaults than those that were shown. Look again.",
  administratorRequired: "This account does not have the administrator role.",
  historyForked: "The history of this vault has two ends. A device with full access has to decide which one it keeps.",
  historyIncomplete: "The service lacks a part of the history of this vault, so nothing can be saved now. Its operator has to bring it back.",
};
export const worded = (code: string): string | undefined => (Object.hasOwn(WORDS, code) ? WORDS[code] : undefined);

/** The code of a refusal, also of one that came through the core as text. */
export const codeOf = (e: unknown): string =>
  e instanceof Refused ? e.code : (/^the service refused: (\w+):/.exec((e as Error)?.message ?? "")?.[1] ?? "");

/** Refusals that need a person: trying again changes nothing. */
export const NEEDS_YOU = ["accountSuspended", "accountClosing", "ownerStorageClosed", "accountDenied", "quotaExceeded", "storageFull", "historyForked", "historyIncomplete"];

export type Signed = { method: string; url: string; headers: Record<string, string> };

export class Refused extends Error {
  status: number;
  code: string;
  constructor(status: number, code: string, message: string) {
    super(worded(code) ?? message);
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

export const transient = (e: unknown) => away(e) || 
  (e instanceof Refused && !NEEDS_YOU.includes(e.code) && (e.status === 429 || e.status >= 500));
