// Small shared parts: icons, dialogs, menus and the evidence strip.

import * as dialog from "@zag-js/dialog";
import * as menu from "@zag-js/menu";
import { normalizeProps, useMachine } from "@zag-js/solid";
import { createMemo, createSignal, createUniqueId, For, onMount, Show, type JSX, type ParentProps, type Resource } from "solid-js";
import { Portal } from "solid-js/web";
import type { Entry } from "../core/types";
import { called, takesNew } from "./copies";
import { checked, coverage, previewed } from "./store";
import { isPdf, isText } from "./Read";
import { plain, when } from "./format";

/** Follows a media query. */
function media(query: string) {
  const m = matchMedia(query);
  const [on, setOn] = createSignal(m.matches);
  m.addEventListener("change", () => setOn(m.matches));
  return on;
}
/** A finger points: no hover, no second button. */
export const coarse = media("(pointer: coarse)");
/** Where the theme makes every control 44 px high; the same query. */
export const roomy = media("(max-width: 760px), (pointer: coarse)");
/** Where the theme has one column. */
export const narrow = media("(max-width: 760px)");
/** One pixel of the theme, which follows the text size of the owner. */
export const pixel = () => parseFloat(getComputedStyle(document.documentElement).fontSize) / (narrow() ? 15 : 13);
/** The height of a row in every list, as whole pixels. */
export const rowHeight = (px: number) => Math.round(narrow() ? 48 * px : coarse() ? Math.max(44, 24 * px) : 24 * px);

const PATHS: Record<string, string> = {
  folder: "M1.500 4v8.500a1 1 0 0 0 1 1h11a1 1 0 0 0 1-1v-7a1 1 0 0 0-1-1H8L6.500 3H2.500a1 1 0 0 0-1 1z",
  file: "M3.500 1.500h6l3 3v10h-9zM9.500 1.500v3h3",
  text: "M3.500 1.500h6l3 3v10h-9zM9.500 1.500v3h3M5.500 7.500h5M5.500 10h3",
  pdf: "M3.500 1.500h6l3 3v10h-9zM9.500 1.500v3h3M5.500 7.500h5M5.500 9.500h5M5.500 11.500h3",
  sheet: "M3.500 1.500h6l3 3v10h-9zM9.500 1.500v3h3M5.500 7.500h5v4.500h-5zM5.500 9.750h5M8 7.500v4.500",
  image: "M2.500 2.500h11a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1zM2 11.500 5.500 8l2.800 2.800 2-2 3.700 3.200M10.500 4.700a1 1 0 1 0 0 2 1 1 0 0 0 0-2",
  video: "M2.500 2.500h11a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1zM6.500 5.500l4 2.500-4 2.500z",
  audio: "M2.500 7v2M5.250 4.500v7M8 2.500v11M10.750 5v6M13.500 7v2",
  archive: "M1.500 3h13v3h-13zM2.500 6v7.500h11V6M6.500 8.500h3",
  move: "M6.500 12.500h-5v-9H6l1.500 1.500h7v2.500M9 11h5.500M12.300 8.700l2.300 2.300-2.300 2.300",
  pen: "M2.500 13.500l.7-3.200 7.600-7.600 2.500 2.500-7.600 7.600z",
  newfolder: "M1.500 4v8.500a1 1 0 0 0 1 1h11a1 1 0 0 0 1-1v-7a1 1 0 0 0-1-1H8L6.500 3H2.500a1 1 0 0 0-1 1zM8 7v4M6 9h4",
  upload: "M8 10.500V2.500M4.800 5.500 8 2.300l3.200 3.200M2.500 10.500v2c0 .6.4 1 1 1h9c.6 0 1-.4 1-1v-2",
  download: "M8 2.500v8M4.800 7.500 8 10.700l3.200-3.200M2.500 10.500v2c0 .6.4 1 1 1h9c.6 0 1-.4 1-1v-2",
  plus: "M8 3v10M3 8h10",
  search: "M7 12A5 5 0 1 0 7 2a5 5 0 0 0 0 10M10.700 10.700 14 14",
  list: "M2.500 4h11M2.500 8h11M2.500 12h11",
  grid: "M2.500 2.500h4.500V7H2.500zM9 2.500h4.500V7H9zM2.500 9h4.500v4.500H2.500zM9 9h4.500v4.500H9z",
  filter: "M2 3.500h12M4.500 8h7M6.500 12.500h3",
  trash: "M2.500 4h11M6 4V2.500h4V4M4 4l.7 9.500h6.600L12 4M6.500 6.500v4.500M9.500 6.500v4.500",
  transfers: "M5 13V3M2.500 5.500 5 3l2.500 2.500M11 3v10M8.500 10.500 11 13l2.500-2.500",
  people: "M6 7.500A2.500 2.500 0 1 0 6 2.500a2.500 2.500 0 0 0 0 5M1.500 13.500c0-2.500 1.800-4 4.500-4s4.500 1.500 4.500 4M10.500 2.800a2.500 2.500 0 0 1 0 4.500M12 9.800c1.600.5 2.500 1.800 2.500 3.700",
  devices: "M2 3h9v7H2zM4 12.500h4M12 6h2.500v7.500H11V11",
  settings: "M8 10.200A2.200 2.200 0 1 0 8 5.800a2.200 2.200 0 0 0 0 4.400M8 1.500v2M8 12.500v2M1.500 8h2M12.500 8h2M3.400 3.400l1.400 1.400M11.200 11.200l1.400 1.400M12.600 3.400l-1.400 1.400M4.800 11.200l-1.400 1.400",
  storage: "M2.500 4c0-1 2.500-1.800 5.500-1.800s5.500.8 5.500 1.800-2.500 1.800-5.500 1.800S2.500 5 2.500 4M2.500 4v8c0 1 2.500 1.800 5.500 1.800s5.500-.8 5.500-1.800V4M2.500 8c0 1 2.500 1.800 5.500 1.800s5.500-.8 5.500-1.800",
  vault: "M2.500 2.500h11v10h-11zM4.500 12.500V14M11.500 12.500V14M8 5a2.500 2.500 0 1 0 0 5 2.500 2.500 0 0 0 0-5M8 7.500h.01",
  lock: "M3.500 7h9v6.500h-9zM5.500 7V5a2.500 2.500 0 0 1 5 0v2",
  check: "M3 8.500 6.500 12 13 4.500",
  recent: "M8 14.200A6.200 6.200 0 1 0 8 1.800a6.200 6.200 0 0 0 0 12.400M8 4.500V8l2.500 1.500",
  left: "M10 3.500 5.500 8 10 12.500",
  link: "M6.800 9.200a2.500 2.500 0 0 0 3.500 0l2.600-2.600a2.500 2.500 0 0 0-3.500-3.500L8.300 4.200M9.200 6.800a2.500 2.500 0 0 0-3.500 0L3.100 9.400a2.500 2.500 0 0 0 3.500 3.500l1.100-1.100",
  close: "M3.500 3.500l9 9M12.500 3.500l-9 9",
  right: "M6 3.500 10.500 8 6 12.500",
  more: "M3.500 8h.01M8 8h.01M12.500 8h.01",
  pause: "M5.500 3v10M10.500 3v10",
  play: "M5 3l7.500 5L5 13z",
  loud: "M2 6v4h2.500L8 13V3L4.500 6zM10.500 5.500a3.500 3.500 0 0 1 0 5M12.500 3.500a6.300 6.300 0 0 1 0 9",
  mute: "M2 6v4h2.500L8 13V3L4.500 6zM10.500 6l4 4M14.500 6l-4 4",
  full: "M2.500 6V2.500H6M10 2.500h3.500V6M13.500 10v3.500H10M6 13.500H2.500V10",
  shrink: "M6 2.500V6H2.500M13.500 6H10V2.500M10 13.500V10h3.500M2.500 10H6v3.500",
  warn: "M8 2 14.500 13.500h-13zM8 6.500v3.500M8 11.900v.1",
  help: "M8 14.200A6.200 6.200 0 1 0 8 1.800a6.200 6.200 0 0 0 0 12.400M6 6.300a2 2 0 1 1 2.800 1.800c-.5.2-.8.6-.8 1.200M8 11.600v.1",
  menu: "M2.500 4h11M2.500 8h11M2.500 12h11",
};

/** A name on one line. A long one is cut in its middle, so that its end and
 *  its extension show. */
export function Name(p: { text: string }) {
  const chars = createMemo(() => [...p.text]);
  const long = () => chars().length > 20;
  return (
    <span class="cut-name" title={p.text}>
      <span class="cut">{long() ? chars().slice(0, -9).join("") : p.text}</span>
      <Show when={long()}><span class="tail">{chars().slice(-9).join("")}</span></Show>
    </span>
  );
}

const KINDS: [string, RegExp][] = [
  ["image", /\.(jpe?g|png|gif|webp|avif|heic|heif|tiff?|bmp|svg|raw|cr2|cr3|nef|arw|dng|orf|rw2)$/i],
  ["video", /\.(mp4|m4v|mov|webm|mkv|avi|mts|m2ts|3gp|wmv|flv|mpg|mpeg|vob)$/i],
  ["audio", /\.(mp3|m4a|m4b|flac|ogg|oga|opus|wav|aif|aiff|aifc|aac|wma|mka)$/i],
  ["sheet", /\.(xlsx?|ods|csv|tsv|numbers)$/i],
  ["archive", /\.(zip|tar|gz|tgz|bz2|xz|zst|7z|rar|iso|dmg)$/i],
  ["pdf", /\.pdf$/i],
  ["text", /\.(docx?|odt|rtf|pages)$/i],
];
/** The kind of an item by its name, which is also the name of its icon. */
export const kindOf = (e: { kind: string; name: string }) =>
  e.kind === "folder" ? "folder" : (KINDS.find(([, r]) => r.test(e.name))?.[0] ?? (isText(e.name) ? "text" : "file"));
const WORDS: Record<string, string> = { folder: "Folder", image: "Picture", video: "Video", audio: "Sound", sheet: "Table", archive: "Archive", pdf: "PDF document", text: "Text", file: "File" };
export const kindWord = (e: { kind: string; name: string }) => WORDS[kindOf(e)];

export function Icon(p: { name: string; class?: string }) {
  return (
    <svg class={`i ${p.name === "folder" ? "dir" : p.name === "more" ? "dots" : ""} ${p.class ?? ""}`} viewBox="0 0 16 16" aria-hidden="true">
      <path d={PATHS[p.name]} />
    </svg>
  );
}

export function IconButton(p: {
  icon: string;
  label: string;
  onClick?: (e: MouseEvent) => void;
  pressed?: boolean;
  disabled?: boolean;
  class?: string;
}) {
  return (
    <button
      type="button"
      class={`btn quiet icon ${p.class ?? ""}`}
      aria-label={p.label}
      title={p.label}
      aria-pressed={p.pressed}
      disabled={p.disabled}
      onClick={(e) => p.onClick?.(e)}
    >
      <Icon name={p.icon} />
    </button>
  );
}

/** A button that opens the file dialog of the system. */
export function FileButton(p: { label: string; accept?: string; primary?: boolean; disabled?: boolean; onFile: (f: File) => void }) {
  return (
    <label class="btn file" classList={{ primary: p.primary, off: p.disabled }}>
      {p.label}
      <input type="file" class="sr" accept={p.accept} disabled={p.disabled} onChange={(e) => {
        const f = e.currentTarget.files?.[0];
        // The same file may be chosen again after a failure.
        e.currentTarget.value = "";
        if (f) p.onFile(f);
      }} />
    </label>
  );
}

/** The same for many files, or for a folder with all its files. */
export function FilesButton(p: { label: string; primary?: boolean; folder?: boolean; onFiles: (f: File[]) => void }) {
  return (
    <label class="btn file" classList={{ primary: p.primary }}>
      {p.label}
      <input type="file" class="sr" multiple {...(p.folder ? { webkitdirectory: true } : {})} onChange={(e) => {
        const f = [...(e.currentTarget.files ?? [])];
        e.currentTarget.value = "";
        if (f.length) p.onFiles(f);
      }} />
    </label>
  );
}

/** A passphrase, which the owner may look at while typing. */
export function Secret(p: { label: string; value: string; onInput: (v: string) => void; autocomplete: string; error?: string; autofocus?: boolean }) {
  const id = createUniqueId();
  const [open, setOpen] = createSignal(false);
  let input!: HTMLInputElement;
  // On a phone the keyboard would cover what the page says first.
  onMount(() => p.autofocus && !coarse() && requestAnimationFrame(() => input.focus()));
  return (
    <div class="field">
      <label for={id}>{p.label}</label>
      <div class="secret">
        <input ref={input} id={id} class="input" type={open() ? "text" : "password"} autocomplete={p.autocomplete} spellcheck={false} autocapitalize="off"
          value={p.value} onInput={(e) => p.onInput(e.currentTarget.value)} aria-invalid={!!p.error} aria-describedby={p.error ? `${id}-e` : undefined} />
        <button type="button" class="btn quiet" aria-pressed={open()} aria-label={`Show: ${p.label}`} onClick={() => setOpen(!open())}>{open() ? "Hide" : "Show"}</button>
      </div>
      <Show when={p.error}><p id={`${id}-e`} class="error" role="alert">{p.error}</p></Show>
    </div>
  );
}

/** Rows that stand for what is still being read. */
export function Skeleton(p: { rows?: number }) {
  return (
    <div class="wait" role="status" aria-label="Loading">
      <For each={Array.from({ length: p.rows ?? 3 })}>{() => <div class="skeleton" />}</For>
    </div>
  );
}

/** What was read, or that it is being read, or why it could not be. */
export function Loaded(p: ParentProps<{ of: Resource<unknown>; retry: () => void }>) {
  return (
    <Show when={!p.of.error} fallback={<div class="section"><p class="error" role="alert">{plain(p.of.error)}</p><div><button class="btn" onClick={() => p.retry()}>Try again</button></div></div>}>
      <Show when={p.of.latest !== undefined} fallback={<Skeleton />}>{p.children}</Show>
    </Show>
  );
}

/** One setting: what it is, and the button that changes it. */
export function Setting(p: ParentProps<{ title: JSX.Element; text: string }>) {
  return (
    <li class="line">
      <span class="grow"><span class="lead">{p.title}</span><br /><span class="small dim">{p.text}</span></span>
      {p.children}
    </li>
  );
}

/** The one fact that a surface about safety opens with. */
export function Standing(p: ParentProps<{ flag: Flag["id"]; mark: Mark; title: JSX.Element; actions?: JSX.Element }>) {
  return (
    <div class="standing" data-mark={p.mark}>
      <span class="strip full"><svg viewBox="0 0 12 12" class={`c-${p.flag}`} aria-hidden="true"><path class={`ev ${p.mark}`} d={SHAPES[p.flag]} /></svg></span>
      <div class="grow">
        <h2>{p.title}</h2>
        <div class="dim">{p.children}</div>
      </div>
      <Show when={p.actions}><div class="actions">{p.actions}</div></Show>
    </div>
  );
}

export function Dialog(
  p: ParentProps<{
    title: string;
    onClose: () => void;
    alert?: boolean;
    wide?: boolean;
    /** Holds the folders of the vault in columns. */
    browses?: boolean;
    footer?: JSX.Element;
  }>,
) {
  const service = useMachine(dialog.machine, () => ({
    id: createUniqueId(),
    defaultOpen: true,
    role: p.alert ? ("alertdialog" as const) : ("dialog" as const),
    closeOnInteractOutside: !p.alert,
    onOpenChange: (d: { open: boolean }) => !d.open && p.onClose(),
  }));
  const api = createMemo(() => dialog.connect(service, normalizeProps));
  return (
    <Portal>
      <div {...api().getBackdropProps()} class="backdrop" />
      <div {...api().getPositionerProps()} class="positioner">
        <div {...api().getContentProps()} class="dialog" classList={{ wide: p.wide, browses: p.browses }}>
          <h2 {...api().getTitleProps()}>{p.title}</h2>
          <div class="inside">{p.children}</div>
          <Show when={p.footer}>
            <footer>{p.footer}</footer>
          </Show>
        </div>
      </div>
    </Portal>
  );
}

export interface Choice {
  id: string;
  label: string;
  icon?: string;
  danger?: boolean;
  rule?: boolean;
  /** The key that does the same. */
  key?: string;
}

/** A menu behind a labelled button, or at a point for a context menu. */
export function Menu(p: {
  label: string;
  items: Choice[];
  onSelect: (id: string) => void;
  trigger?: (props: any) => JSX.Element;
  at?: { x: number; y: number };
  onClose?: () => void;
}) {
  const service = useMachine(menu.machine, () => ({
    id: createUniqueId(),
    "aria-label": p.label,
    defaultOpen: !!p.at,
    // The point goes in as the rectangle to stand beside: a menu that starts
    // open does not read `anchorPoint`, and would open outside the window.
    positioning: p.at
      ? { placement: "bottom-start" as const, strategy: "fixed" as const, getAnchorRect: () => ({ ...p.at!, width: 0, height: 0 }) }
      : { placement: "bottom-end" as const, strategy: "fixed" as const },
    onSelect: (d: { value: string }) => p.onSelect(d.value),
    onOpenChange: (d: { open: boolean }) => !d.open && p.onClose?.(),
  }));
  const api = createMemo(() => menu.connect(service, normalizeProps));
  // The list behind the menu may change while it is open. Items that say the
  // same stay in the page, or a press that has begun would hit nothing.
  const items = createMemo(() => p.items, undefined, { equals: (a, b) => JSON.stringify(a) === JSON.stringify(b) });
  return (
    <>
      {p.trigger?.(api().getTriggerProps())}
      <Portal>
        <div {...api().getPositionerProps()}>
          <div {...api().getContentProps()} class="menu">
            <For each={items()}>
              {(i) => (
                <>
                  <Show when={i.rule}>
                    <hr />
                  </Show>
                  <div {...api().getItemProps({ value: i.id })}>
                    <Show when={i.icon}>
                      <Icon name={i.icon!} />
                    </Show>
                    {i.label}
                    <Show when={i.key && !coarse()}><kbd aria-hidden="true">{i.key}</kbd></Show>
                  </div>
                </>
              )}
            </For>
          </div>
        </div>
      </Portal>
    </>
  );
}

// -- evidence ------------------------------------------------------------------------

export type Mark = "filled" | "hollow" | "pending" | "failed";
export interface Flag {
  id: "stored" | "committed" | "recoverable" | "verified" | "backedUp" | "preview";
  label: string;
  mark: Mark;
  text: string;
}

const SHAPES: Record<Flag["id"], string> = {
  stored: "M1.500 1.500h9v9h-9z",
  committed: "M6 1a5 5 0 1 0 0 10A5 5 0 0 0 6 1z",
  recoverable: "M6 .8 11.200 6 6 11.200.800 6z",
  verified: "M6 1l5 9.500H1z",
  backedUp: "M3.500 1h5L11.500 6l-3 5h-5L.500 6z",
  preview: "M1 3h10v6H1z",
};

/** The evidence of the current version of a file, each on its own. */
export function evidence(e: Entry): Flag[] {
  const c = coverage();
  const known = checked[`${e.id}/${e.version}`];
  const copies = c?.targets.filter((t) => t.role !== "primary" && takesNew(t)) ?? [];
  const confirmed = c?.targets
    .map((t) => t.confirmed && { ...t.confirmed, target: called(t) })
    .filter((x) => x && x.number >= e.revision)[0];
  const covered = copies.filter((t) => t.covered >= e.revision);
  const lagging = copies.filter((t) => t.covered < e.revision);
  return [
    {
      id: "stored",
      label: "Stored",
      mark: "filled",
      text: "The service holds every part of the file and confirmed the length and checksum of each.",
    },
    {
      id: "committed",
      label: "Catalog committed",
      mark: "filled",
      text: `The signed history of the vault lists this version, at revision ${e.revision}; this browser checked it.`,
    },
    {
      id: "recoverable",
      label: "Independently recoverable",
      mark: "hollow",
      text: confirmed
        ? `This browser cannot check storage by itself. The service reports that a desktop confirmed ${confirmed.target} up to revision ${confirmed.number}, ${when(confirmed.at * 1000)}.`
        : "A browser cannot check the storage without the service, and no desktop app has done so for this version yet.",
    },
    {
      id: "verified",
      label: "Verified",
      mark: known ? (known.ok ? "filled" : "failed") : "hollow",
      text: known
        ? known.ok
          ? `This browser read the whole file back and it matched, ${when(known.at)}.`
          : `The last check failed, ${when(known.at)}.`
        : "Not read back in full on this browser.",
    },
    {
      id: "backedUp",
      label: "Backed up",
      mark: copies.length && lagging.length === copies.length ? "pending" : "hollow",
      text: !copies.length
        ? "There is no second storage place."
        : covered.length
          ? `The service reports a copy at ${covered.map(called).join(", ")}. That is its own statement until a desktop checks the copy.`
          : `Copying to ${lagging.map(called).join(", ")}: ${lagging[0].lag} ${lagging[0].lag === 1 ? "revision" : "revisions"} behind.`,
    },
    {
      id: "preview",
      label: "Preview ready",
      mark: previewed[`${e.version}`] ? "filled" : "hollow",
      text: previewed[`${e.version}`]
        ? "An encrypted preview exists. It says nothing about integrity."
        : e.media
          ? "No preview yet. The file itself is not affected."
          : isPdf(e.name) || isText(e.name)
            ? "This kind of file has no stored preview. The browser opens the file itself."
            : "This kind of file has no preview.",
    },
  ];
}

/** The marks while the record of an upload is being saved. Nothing of the
 *  whole version is confirmed yet. */
export function publishing(): Flag[] {
  const later = "Not before the history lists this version.";
  return [
    { id: "stored", label: "Stored", mark: "pending", text: "The parts are sent. The record that joins them is being stored." },
    { id: "committed", label: "Catalog committed", mark: "pending", text: "The history of the vault does not list this version yet." },
    { id: "recoverable", label: "Independently recoverable", mark: "hollow", text: later },
    { id: "verified", label: "Verified", mark: "hollow", text: "Not read back yet." },
    { id: "backedUp", label: "Backed up", mark: "hollow", text: later },
    { id: "preview", label: "Preview ready", mark: "hollow", text: later },
  ];
}

const RANK: Mark[] = ["failed", "pending", "hollow", "filled"];

/** What a row says first to a screen reader: its worst state. */
export function worst(flags: Flag[]) {
  const problem = [...flags]
    .filter((f) => f.mark === "failed" || f.mark === "pending")
    .sort((a, b) => RANK.indexOf(a.mark) - RANK.indexOf(b.mark))[0];
  return problem ? `${problem.label} ${problem.mark}` : "Stored and committed";
}

export function Glyph(p: { flag: Flag }) {
  return (
    <svg viewBox="0 0 12 12" class={`c-${p.flag.id}`} aria-hidden="true">
      <title>{`${p.flag.label}: ${p.flag.mark}. ${p.flag.text}`}</title>
      <path class={`ev ${p.flag.mark}`} d={SHAPES[p.flag.id]} />
    </svg>
  );
}

export function Strip(p: { flags: Flag[]; full?: boolean }) {
  return (
    <span
      class={`strip ${p.full ? "full" : ""}`}
      role="img"
      aria-label={p.flags.map((f) => `${f.label} ${f.mark}`).join(", ")}
    >
      <For each={p.flags}>{(f) => <Glyph flag={f} />}</For>
    </span>
  );
}

/** Only what is wrong with a file, where it has no room for every mark. */
export function Problems(p: { flags: Flag[] }) {
  const bad = () => p.flags.filter((f) => f.mark === "failed" || f.mark === "pending");
  return <Show when={bad().length}><Strip flags={bad()} /></Show>;
}

/** The side of a surface that says how it is: a small heading and what is
 *  below it. */
export function Part(p: ParentProps<{ title: string; class?: string; body?: string }>) {
  return <section class={p.class}><h2>{p.title}</h2><div class={p.body}>{p.children}</div></section>;
}

/** Which way a list of items shows in the upper half. */
export function Picker(p: { grid: boolean; onPick: (grid: boolean) => void }) {
  return (
    <div class="seg" role="group" aria-label="Show as">
      <button type="button" aria-label="Show as grid" title="Tiles" aria-pressed={p.grid} onClick={() => p.onPick(true)}><Icon name="grid" /></button>
      <button type="button" aria-label="Show as list" title="List" aria-pressed={!p.grid} onClick={() => p.onPick(false)}><Icon name="list" /></button>
    </div>
  );
}

export function State(p: ParentProps<{ icon?: string }>) {
  return <div class="state">{p.children}</div>;
}
