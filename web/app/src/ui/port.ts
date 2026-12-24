// How the page of the own files and the frames of the shared folders know
// each other. All of them are pages of this origin and of one person; each
// holds the keys of its own vault only.

import type { Core } from "../core/client";
import type { Job, Vault } from "../core/types";
import { SHARED } from "../core/place";

/** A shared folder in the sidebar. */
export interface Row {
  vaultId: string;
  /** Unknown until it was open once. */
  name: string;
  open: boolean;
  /** Whether this person may change it, once it is open. */
  writable?: boolean;
  /** Something in it needs the person. */
  needs?: string;
}

/** A move between two vaults, as every page shows it. */
export interface Move {
  id: string;
  from: string;
  to: string;
  title: string;
  target: string;
  done: number;
  files: number;
  state: "moving" | "stopped";
  reason: string;
}

export interface Gain { name: string; role: string }
export interface Audience { files: number; folders: number; bytes: number; gains: Gain[]; target: string; confirm: string }

/** What every page offers to the others. */
export interface Port {
  core(): Core;
  vault(): Vault | null;
  title(): string;
  /** Until its vault is open; throws when it does not open. */
  ready(): Promise<void>;
  unfinished(): number;
  names(): string[];
  working(): boolean;
  /** One signed change, and the new state in the page. */
  change(op: string, params: Record<string, unknown>, again?: boolean): Promise<any>;
  made<T>(work: () => Promise<T>, again?: boolean): Promise<T | undefined>;
  keepMark(): Promise<void>;
  /** One file through the ordinary queue; the answer is the finished job. */
  put(file: File, folder: string, collision?: "ask" | "newVersion", expects?: string): Promise<Job>;
  /** Whether the person agreed that the owner's recovery covers uploads. */
  mayAdd(): Promise<boolean>;
}

/** What the page of the own files does for its frames. */
export interface Host {
  secret(): string;
  own(): string | null;
  rows(): Row[];
  moves(): Move[];
  /** Calls `f` after each change of the rows and the moves. */
  watch(f: () => void): () => void;
  /** Shows a shared folder, or the own files. */
  show(id: string | null): void;
  touch(): void;
  leave(how: "Lock" | "Sign out"): void;
  /** What a frame learned about its vault. */
  tell(id: string, what: { name?: string; needs?: string }): void;
  /** This browser has no key of the vault any more. */
  gone(id: string, text: string): void;
  keepKit(id: string): Promise<void>;
  newKey(id: string, progress: (left: number) => void): Promise<void>;
  audience(from: string, to: string, ids: string[]): Promise<Audience>;
  move(from: string, to: string, ids: string[], confirm: string): Promise<void>;
  again(move: string): void;
  giveUp(move: string): void;
}

type Paged = Window & { driveHost?: Host; drivePort?: Port };

/** The page of the own files, seen from a frame. */
export const above: Host | null = SHARED ? ((window.parent as Paged).driveHost ?? null) : null;
export const offer = (p: Port) => void ((window as Paged).drivePort = p);
export const serve = (h: Host) => void ((window as Paged).driveHost = h);
export const portOf = (f: HTMLIFrameElement | undefined) => (f?.contentWindow as Paged | null | undefined)?.drivePort;
/** The own files, as an end of a move. */
export const OWN = "";
