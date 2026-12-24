// A ZIP archive of files that are read from the vault one part at a time:
// stored without compression, with ZIP64 where it is needed. Its length is
// known before the first byte, so that the browser can show the progress.

/** An entry of the archive, as the core lists it. */
export interface Item {
  path: string;
  folder?: boolean;
  id?: string;
  version?: string;
  size?: number;
  mtimeMs?: number;
  segments?: number[];
  error?: string;
}

/** One piece of the archive, in order. */
export type Piece =
  | { t: "bytes"; bytes: Uint8Array }
  /** A part of a file. */
  | { t: "part"; item: Item; index: number; length: number }
  /** What follows the data of a file: its checksum, known by then. */
  | { t: "tail"; item: Item; length: number };

const FULL = 0xffffffff;
const text = new TextEncoder();

class Bytes {
  private parts: number[] = [];
  constructor(...first: [number, number][]) {
    this.add(...first);
  }
  /** Numbers with their width in bytes, little-endian. */
  add(...list: [number, number][]) {
    for (const [value, width] of list) {
      let v = value;
      for (let i = 0; i < width; i++) {
        this.parts.push(v % 256);
        v = Math.floor(v / 256);
      }
    }
    return this;
  }
  end(...more: Uint8Array[]) {
    const out = new Uint8Array(this.parts.length + more.reduce((n, m) => n + m.length, 0));
    out.set(this.parts);
    let at = this.parts.length;
    for (const m of more) {
      out.set(m, at);
      at += m.length;
    }
    return out;
  }
}

/** Date and time of the old form: local time in steps of two seconds. */
function dos(ms: number): [number, number][] {
  const d = new Date(ms);
  const year = Math.min(127, Math.max(0, d.getFullYear() - 1980));
  return [
    [(d.getHours() << 11) | (d.getMinutes() << 5) | (d.getSeconds() >> 1), 2],
    [(year << 9) | ((d.getMonth() + 1) << 5) | d.getDate(), 2],
  ];
}

/** The exact time, which newer programs read. */
const exact = (ms: number) => new Bytes([0x5455, 2], [5, 2], [1, 1], [Math.min(FULL, Math.max(0, Math.floor(ms / 1000))), 4]).end();

/** UTF-8 names, and a checksum that comes after the data. */
const FLAGS = 0x0808;

export class Archive {
  pieces: Piece[] = [];
  size = 0;
  /** The bytes of the files themselves. */
  data = 0;
  private entries = new Map<Item, { name: Uint8Array; at: number; crc: number }>();
  /** Where the directory begins. */
  private start = 0;

  constructor(items: Item[]) {
    const now = Date.now();
    for (const item of items) {
      const name = text.encode(item.folder ? `${item.path}/` : item.path);
      const size = item.size ?? 0;
      const big = size >= FULL;
      const time = item.mtimeMs ?? now;
      const extra = [exact(time)];
      if (big) extra.push(new Bytes([1, 2], [16, 2], [size, 8], [size, 8]).end());
      const length = extra.reduce((n, e) => n + e.length, 0);
      this.entries.set(item, { name, at: this.size, crc: 0 });
      this.push({
        t: "bytes",
        bytes: new Bytes(
          [0x04034b50, 4], [big ? 45 : 20, 2], [item.folder ? 0x0800 : FLAGS, 2], [0, 2], ...dos(time),
          [0, 4], [big ? FULL : size, 4], [big ? FULL : size, 4], [name.length, 2], [length, 2],
        ).end(name, ...extra),
      });
      if (item.folder) continue;
      (item.segments ?? []).forEach((n, index) => {
        this.push({ t: "part", item, index, length: n });
        this.data += n;
      });
      this.push({ t: "tail", item, length: big ? 24 : 16 });
    }
    this.start = this.size;
    // The directory has the same length whatever the checksums are.
    this.push({ t: "bytes", bytes: this.directory() });
  }

  private push(p: Piece) {
    this.pieces.push(p);
    this.size += p.t === "bytes" ? p.bytes.length : p.length;
  }

  lengths() {
    return this.pieces.map((p) => (p.t === "bytes" ? p.bytes.length : p.length));
  }

  tail(item: Item, crc: number) {
    this.entries.get(item)!.crc = crc;
    const width = item.size! >= FULL ? 8 : 4;
    return new Bytes([0x08074b50, 4], [crc, 4], [item.size!, width], [item.size!, width]).end();
  }

  /** The list of all entries at the end, once every checksum is known. */
  directory() {
    const start = this.start;
    const now = Date.now();
    const parts = [...this.entries].map(([item, { name, at, crc }]) => {
      const size = item.size ?? 0;
      const wide: [number, number][] = [];
      if (size >= FULL) wide.push([size, 8], [size, 8]);
      if (at >= FULL) wide.push([at, 8]);
      const time = item.mtimeMs ?? now;
      const extra = [exact(time)];
      if (wide.length) extra.push(new Bytes([1, 2], [wide.length * 8, 2], ...wide).end());
      return new Bytes(
        [0x02014b50, 4], [(3 << 8) | 45, 2], [wide.length ? 45 : 20, 2], [item.folder ? 0x0800 : FLAGS, 2], [0, 2], ...dos(time),
        [crc, 4], [Math.min(size, FULL), 4], [Math.min(size, FULL), 4], [name.length, 2], [extra.reduce((n, e) => n + e.length, 0), 2],
        [0, 2], [0, 2], [0, 2], [(item.folder ? 0o40755 : 0o100644) * 65536 + (item.folder ? 16 : 0), 4], [Math.min(at, FULL), 4],
      ).end(name, ...extra);
    });
    const length = parts.reduce((n, p) => n + p.length, 0);
    const count = parts.length;
    const end = new Bytes();
    if (count >= 0xffff || start >= FULL || length >= FULL)
      end.add(
        [0x06064b50, 4], [44, 8], [(3 << 8) | 45, 2], [45, 2], [0, 4], [0, 4], [count, 8], [count, 8], [length, 8], [start, 8],
        [0x07064b50, 4], [0, 4], [start + length, 8], [1, 4],
      );
    end.add([0x06054b50, 4], [0, 2], [0, 2], [Math.min(count, 0xffff), 2], [Math.min(count, 0xffff), 2], [Math.min(length, FULL), 4], [Math.min(start, FULL), 4], [0, 2]);
    return new Bytes().end(...parts, end.end());
  }
}
