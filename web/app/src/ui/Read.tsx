// What a file says: the beginning of a text, and the pages of a PDF. Both
// come from verified parts, and nothing in them runs.

import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import type { Entry } from "../core/types";
import type { Pdf } from "./pdf";
import { core } from "./store";
import { plain, plural } from "./format";

const TEXT = /\.(txt|md|markdown|rst|log|csv|tsv|json|jsonl|ya?ml|toml|ini|cfg|conf|env|xml|svg|html?|css|js|mjs|jsx|ts|tsx|py|rb|rs|go|c|h|cc|cpp|hpp|java|kt|swift|sh|bash|zsh|fish|ps1|bat|sql|lua|pl|php|r|tex|bib|srt|vtt|diff|patch|pi|nix|gitignore)$/i;
export const isText = (name: string) => TEXT.test(name);
export const isPdf = (name: string) => /\.pdf$/i.test(name);

const FIRST = 1 << 20;

export function TextView(p: { entry: Entry }) {
  const [text, setText] = createSignal<string>();
  const [note, setNote] = createSignal("");
  const shown = createMemo(() => p.entry.version);
  createEffect(on(shown, async (version) => {
    let over = false;
    onCleanup(() => (over = true));
    setText();
    setNote("Opening…");
    try {
      const plan = await core.call("readPlan", { id: p.entry.id, version });
      const bytes = new Uint8Array(Math.min(FIRST, plan.size));
      for (let i = 0, at = 0; at < bytes.length; i++) {
        const part: Uint8Array = await core.segment(p.entry.id, version!, i);
        if (over) return;
        bytes.set(part.subarray(0, bytes.length - at), at);
        at += part.length;
      }
      const cut = plan.size > bytes.length;
      let read = "";
      try {
        // A cut may fall inside a letter, which then waits for its rest.
        read = new TextDecoder("utf-8", { fatal: true }).decode(bytes, { stream: cut });
      } catch {
        return void setNote("This file is not a text in UTF-8. Download it to open it.");
      }
      if (read.includes("\0")) return void setNote("This file is not a text. Download it to open it.");
      setText(read);
      setNote(cut ? "Only the first MiB shows here." : read ? "" : "The file is empty.");
    } catch (e) {
      if (!over) setNote(plain(e));
    }
  }));
  return (
    <>
      <Show when={text()}><pre class="text" tabindex="0" aria-label={`Text of ${p.entry.name}`}>{text()}</pre></Show>
      <Show when={note()}><p class="dim">{note()}</p></Show>
    </>
  );
}

function Page(p: { pdf: Pdf; n: number; root: HTMLElement }) {
  let place!: HTMLDivElement;
  const [error, setError] = createSignal("");
  onMount(() => {
    let stop = () => {};
    let near = false;
    let drawn = 0;
    const draw = () => {
      stop();
      drawn = place.clientWidth;
      stop = p.pdf.draw(p.n, place, (m) => setError(m));
    };
    const seen = new IntersectionObserver(([e]) => {
      near = e.isIntersecting;
      if (near) return draw();
      stop();
      stop = () => {};
      // A page that left the view gives its memory back.
      place.querySelector("canvas")?.remove();
    }, { root: p.root, rootMargin: "100% 0px" });
    seen.observe(place);
    // A page that shows in another size is drawn again, or it would blur.
    let timer = 0;
    const sized = new ResizeObserver(() => {
      clearTimeout(timer);
      timer = window.setTimeout(() => near && Math.abs(place.clientWidth - drawn) > 0.05 * drawn && draw(), 150);
    });
    sized.observe(place);
    onCleanup(() => (seen.disconnect(), sized.disconnect(), clearTimeout(timer), stop()));
  });
  return (
    <div class="sheet" ref={place} role="img" aria-label={`Page ${p.n}`} style={{ "aspect-ratio": String(p.pdf.ratio), "--ratio": String(p.pdf.ratio) }}>
      <Show when={error()}><p class="dim">{error()}</p></Show>
    </div>
  );
}

export function PdfView(p: { entry: Entry }) {
  let root!: HTMLDivElement;
  const [pdf, setPdf] = createSignal<Pdf>();
  const [note, setNote] = createSignal("Opening…");
  const [at, setAt] = createSignal(1);
  const shown = createMemo(() => p.entry.version);
  createEffect(on(shown, async (version) => {
    let over = false;
    onCleanup(() => {
      over = true;
      pdf()?.close();
      setPdf();
    });
    setNote("Opening…");
    try {
      // The reader is large, so it loads with the first document.
      const { open } = await import("./pdf");
      const plan = await core.call("readPlan", { id: p.entry.id, version });
      const made = await open(plan, (i) => core.segment(p.entry.id, version!, i));
      if (over) return made.close();
      setPdf(made);
      setNote("");
    } catch (e) {
      if (!over) setNote((e as Error).name === "PasswordException" ? "This PDF asks for a password. Download it to open it." : `This PDF cannot be shown: ${plain(e)}`);
    }
  }));
  const scrolled = () => {
    const middle = root.scrollTop + root.clientHeight / 2;
    const i = [...root.querySelectorAll<HTMLElement>(".sheet")].findIndex((s) => s.offsetTop + s.offsetHeight >= middle);
    if (i >= 0) setAt(i + 1);
  };
  return (
    <>
      <div class="sheets" ref={root} tabindex="0" role="group" aria-label={`Pages of ${p.entry.name}`} hidden={!pdf()} onScroll={scrolled}>
        <Show when={pdf()} keyed>
          {(d) => <For each={Array.from({ length: d.pages }, (_, i) => i + 1)}>{(n) => <Page pdf={d} n={n} root={root} />}</For>}
        </Show>
      </div>
      <Show when={note()} fallback={<p class="small dim" role="status">Page {at()} of {plural(pdf()?.pages ?? 0, "page")}</p>}>
        <p class="dim">{note()}</p>
      </Show>
    </>
  );
}
