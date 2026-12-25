// The PDF reader, which only a PDF loads. It draws pages on canvases from
// verified parts of the file. Scripts, forms, links and attachments of a
// document are never looked at, and the page policy lets nothing load from
// elsewhere.

import { getDocument, GlobalWorkerOptions, PDFDataRangeTransport, type PDFPageProxy, type RenderTask, version } from "pdfjs-dist";
import workerUrl from "pdfjs-dist/build/pdf.worker.min.mjs?url";

GlobalWorkerOptions.workerSrc = workerUrl;
const DATA = `/assets/pdf-${version}/`;

export interface Pdf {
  pages: number;
  /** Width by height of the first page, for the places of the others. */
  ratio: number;
  /** Draws a page into its place; the answer stops it. */
  draw(n: number, into: HTMLElement, failed: (why: string) => void): () => void;
  close(): void;
}

class Parts extends PDFDataRangeTransport {
  constructor(private plan: { size: number; segments: number[] }, private part: (i: number) => Promise<Uint8Array>, private failed: (e: Error) => void) {
    super(plan.size, null);
  }
  override requestDataRange(begin: number, end: number) {
    void this.read(begin, end).then((chunk) => this.onDataRange(begin, chunk), this.failed);
  }
  private async read(begin: number, end: number) {
    const out = new Uint8Array(end - begin);
    let at = 0;
    for (const [i, length] of this.plan.segments.entries()) {
      if (at < end && at + length > begin) {
        const bytes = await this.part(i);
        const from = Math.max(begin, at);
        out.set(bytes.subarray(from - at, Math.min(end, at + length) - at), from - begin);
      }
      at += length;
    }
    return out;
  }
}

export async function open(plan: { size: number; segments: number[] }, part: (i: number) => Promise<Uint8Array>): Promise<Pdf> {
  let lost: (e: Error) => void = () => {};
  const broken = new Promise<never>((_, no) => (lost = no));
  broken.catch(() => {});
  const loading = getDocument({
    range: new Parts(plan, part, (e) => lost(e)),
    rangeChunkSize: 1 << 18,
    disableAutoFetch: true,
    disableStream: true,
    enableXfa: false,
    stopAtErrors: false,
    maxImageSize: 100_000_000,
    cMapUrl: `${DATA}cmaps/`,
    cMapPacked: true,
    standardFontDataUrl: `${DATA}standard_fonts/`,
    wasmUrl: `${DATA}wasm/`,
    iccUrl: `${DATA}iccs/`,
  });
  try {
    const doc = await Promise.race([loading.promise, broken]);
    const first = (await Promise.race([doc.getPage(1), broken])).getViewport({ scale: 1 });
    return {
      pages: doc.numPages,
      ratio: first.width / first.height,
      draw(n, into, failed) {
        let task: RenderTask | undefined;
        let page: PDFPageProxy | undefined;
        let over = false;
        void (async () => {
          try {
            page = await Promise.race([doc.getPage(n), broken]);
            if (over) return;
            const one = page.getViewport({ scale: 1 });
            const scale = Math.min(4, (into.clientWidth * Math.min(2, devicePixelRatio || 1)) / one.width);
            const viewport = page.getViewport({ scale });
            const canvas = document.createElement("canvas");
            canvas.width = Math.floor(viewport.width);
            canvas.height = Math.floor(viewport.height);
            into.style.aspectRatio = String(one.width / one.height);
            into.style.setProperty("--ratio", String(one.width / one.height));
            // Annotations are not drawn: a form or a link shows nothing here.
            task = page.render({ canvas, viewport, annotationMode: 0 });
            await task.promise;
            if (over) return;
            into.querySelector("canvas")?.remove();
            into.append(canvas);
          } catch (e) {
            if (!over) failed(`This page cannot be shown: ${(e as Error).message}`);
          }
        })();
        return () => {
          over = true;
          task?.cancel();
          page?.cleanup();
        };
      },
      close: () => void loading.destroy(),
    };
  } catch (e) {
    void loading.destroy();
    throw e;
  }
}
