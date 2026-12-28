// The messages between the page and the core worker, and the shapes that
// the core answers with.

export type JobState =
  | "queued"
  | "preparing"
  | "transferring"
  | "waitingForNetwork"
  | "paused"
  | "blocked"
  | "publishing"
  | "complete"
  | "canceled"
  | "failed";

export type Collision = "ask" | "newVersion" | "keepBoth";

/** How much of the content a search looks through: files whose kind is
 *  covered, those that are indexed, and those of which only the beginning is. */
export interface ContentCoverage {
  covered: number;
  indexed: number;
  cut: number;
}

/** What another device is uploading: a provisional preview of a file that is
 *  not saved. `data` is a small JPEG in base64. */
export interface Uploading {
  upload: string;
  name: string;
  size: number;
  from?: string;
  provisional: true;
  data: string;
}

/** The fragments of the content index: being read here, being made on other
 *  devices, and how many of those are not there yet. */
export interface IndexState {
  reading: boolean;
  waiting: number;
  /** Counts the times that the search got a newer index. */
  shown: number;
  coverage?: { content: ContentCoverage };
  error: string;
}

/** A streaming copy of a video: the usual one, or the one for a slow connection. */
export type Copy = "proxy" | "proxy-low";

export interface Job {
  id: string;
  batch: string;
  direction: "upload" | "download";
  name: string;
  folder: string;
  /** The item that a finished upload became. */
  item?: string;
  state: JobState;
  reason: string;
  size: number;
  /** Confirmed original bytes. */
  done: number;
  /** Bytes that were sent or read again. */
  retried: number;
  retries: number;
  /** Verified bytes per second since the job started moving. */
  speed: number;
  error?: string;
  /** The name that it went under, beside the file of another device. */
  conflict?: string;
  /** The revision that holds a finished upload. */
  revision?: number;
  /** The version that a finished upload made. */
  version?: string;
  /** Its record is being saved, also while it waits in between. */
  publishing?: boolean;
}

export interface Entry {
  id: string;
  name: string;
  kind: "folder" | "file";
  version: string | null;
  revision: number;
  versions: number;
  similar: boolean;
  /** One side of a change that two devices made at the same time. */
  conflict: boolean;
  media: string | null;
  path?: string;
  parent?: string;
  /** Of a recent file: when its version was committed, in seconds, and by
   *  which device. */
  at?: number;
  device?: string | null;
  /** Of a match in the content: the field that holds the words. */
  within?: string | null;
  /** Shown before its change is saved. */
  saving?: boolean;
}

export interface Folder {
  id: string;
  path: { id: string; name: string }[];
  head: number;
  entries: Entry[];
}

export interface Facts {
  size?: number;
  mtimeMs?: number;
  contentType?: string;
  error?: string;
}

export interface Vault {
  vaultId: string;
  deviceId: string;
  label: string;
  head: number;
  headDigest: string;
  verifiedAt: number;
  owner: boolean;
  contribute: boolean;
  derive: boolean;
  recoveryEpoch: number;
  recovery: "created" | "kit-exported" | "recovery-ready";
  /** What the test of the kit read, and the words for it. */
  recoveryRead: "independent" | "service" | null;
  recoveryNote: string | null;
  /** The history is not whole, or could not be checked for a day. */
  historyWarning: string | null;
  root: string;
  name: string | null;
  witnesses: number;
  /** How many devices own the vault. */
  ownerDevices: number;
  /** In a shared folder, whose device this is; none for the owner. */
  person: { name: string; member: string; role: "read" | "contribute" | "manage" } | null;
}

/** The space of a vault. What is free is the quota less both others. */
export interface Usage {
  usedBytes: number;
  reservedBytes: number;
  quotaBytes: number;
}

/** What the preflight of an upload saw at its destination. */
export interface Seen {
  /** Names of the same source folder that only look alike. */
  alike?: string[];
  /** The version that a new one may follow. */
  expects?: string;
}

/** A file that the server downloads from the web, or unzips. */
export interface Fetch {
  id: string;
  /** None of these when no key of this browser opens it. */
  name?: string;
  url?: string;
  site?: string;
  /** It unzips a ZIP file of the vault, and there is no link. */
  stored?: boolean;
  folder?: string;
  unzip: boolean;
  files: number;
  leftOut: number;
  size: number;
  bytes: number;
  state: "waiting" | "fetching" | "fetched" | "saving" | "lost" | "failed";
  /** Why it failed, in words. */
  reason?: string;
  /** What went wrong when this browser tried to save or repeat it. */
  trouble?: string;
  /** It is not tried again by itself. */
  stuck?: boolean;
  /** What this browser does next for it. */
  due?: "finish" | "again" | null;
  /** When it began, in seconds. */
  at: number;
}

/** What the server found at a link, or in a ZIP file of the vault. */
export interface Found {
  look: number;
  url: string;
  site: string;
  name: string;
  size: number;
  /** It is a page and no file. */
  page: boolean;
  zip: { files: number; size: number; name: string; leftOut: Record<string, number>; leftOutAll: number; some: { path: string; size: number }[] } | null;
  /** Why a ZIP file cannot be unzipped. */
  closed: string | null;
}

export type ToWorker =
  | { t: "call"; id: number; req: Record<string, unknown>; input?: Uint8Array }
  | { t: "upload"; job: Job; file: File; folder: string; collision: Collision; saved?: Uint8Array; seen?: Seen }
  | { t: "pause" | "cancel"; job: string }
  | { t: "resume"; job: string; collision?: Collision; folder?: string }
  /** This browser is temporary: no preview is kept for later. */
  | { t: "keepNothing" }
  /** The name of the cache for the previews of this vault. */
  | { t: "shelf"; name: string }
  | { t: "limit"; bytesPerSecond: number }
  /** The service answers again: what waits for it tries at once. */
  | { t: "nudge" }
  | { t: "segment"; id: number; item: string; version: string; index: number; copy?: Copy; verify?: number }
  /** Reads a part soon, which the page will ask for next. */
  | { t: "ahead"; item: string; version: string; index: number }
  /** Whether what was read with this number is the whole file, and its CRC-32. */
  | { t: "checked"; id: number; item: string; version: string; verify: number }
  | { t: "copyPlan"; id: number; item: string; version: string; copy: Copy }
  /** Whether the server has a converter for a video. */
  | { t: "convertible"; id: number }
  /** Lends one version of a video to it. */
  | { t: "lend"; id: number; item: string; version: string; lines: number }
  | { t: "converted"; id: number; run: number; piece: number; at: number }
  /** The downloads of the server from the web; what is due is done. */
  | { t: "fetches"; id: number }
  | { t: "fetchLook"; id: number; of: { url: string } | { item: string } }
  | { t: "fetchStart"; id: number; look: number; folder: string; name: string; unzip: boolean }
  | { t: "fetchAgain" | "fetchEnd"; id: number; fetch: string }
  | { t: "sidecar"; id: number; item: string; version: string; role: string }
  | { t: "abort"; id: number }
  | { t: "verify"; id: number; item: string; version: string };

export type FromWorker =
  | { t: "ready" }
  /** The core could not be loaded. */
  | { t: "dead" }
  | { t: "answer"; id: number; ok?: any; data?: Uint8Array; error?: { kind: string; message: string } }
  | { t: "job"; job: Job }
  /** What a later page needs to go on, or null when nothing is left. */
  | { t: "saved"; job: string; data: Uint8Array | null }
  /** A request about the vault left, or its wait ended. */
  | { t: "asked"; open: 1 | -1 }
  /** This browser made the previews of a version. */
  | { t: "previews"; version: string }
  /** What the content index of the search is doing. */
  | { t: "index"; state: IndexState }
  /** A download from the web is in the vault. */
  | { t: "fetched"; name: string; files: number; node: string; folder: string }
  | { t: "changed" };
