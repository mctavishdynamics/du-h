// Loads the browser build of the client core (drive_web.wasm) in a page or
// in Node, and wraps its one JSON call. The same module writes from a
// browser and reads in the browser reader; nothing here knows the format.

/** Base64 of bytes, in a page and in Node. */
export function toBase64(bytes) {
  let text = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    text += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
  }
  return btoa(text);
}

/** Bytes of base64, in a page and in Node. */
export function fromBase64(text) {
  const raw = atob(text);
  const out = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
  return out;
}

/** An error that the module returned, with its kind. */
export class DriveError extends Error {
  constructor(kind, message) {
    super(message);
    this.kind = kind;
  }
}

/**
 * Instantiates the module from its bytes. The page supplies randomness from
 * the platform's secure source and the clock; nothing else crosses.
 */
export async function load(wasmBytes) {
  let memory = null;
  const imports = {
    env: {
      drive_random(ptr, len) {
        try {
          const view = new Uint8Array(memory.buffer, ptr, len);
          // getRandomValues fills at most 65536 bytes per call.
          for (let at = 0; at < len; at += 65536) {
            globalThis.crypto.getRandomValues(view.subarray(at, Math.min(len, at + 65536)));
          }
          return 0;
        } catch {
          return 1;
        }
      },
      drive_now() {
        return Date.now() / 1000;
      },
    },
  };
  const { instance } = await WebAssembly.instantiate(wasmBytes, imports);
  const ex = instance.exports;
  memory = ex.memory;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  /** Sends one request and returns its answer, or throws a DriveError. */
  function call(request) {
    const bytes = encoder.encode(JSON.stringify(request));
    const ptr = ex.drive_alloc(bytes.length);
    new Uint8Array(memory.buffer, ptr, bytes.length).set(bytes);
    // drive_call takes the request memory back.
    const out = ex.drive_call(ptr, bytes.length);
    const len = new DataView(memory.buffer).getUint32(out, true);
    const text = decoder.decode(new Uint8Array(memory.buffer, out + 4, len));
    ex.drive_free(out, 4 + len);
    const answer = JSON.parse(text);
    if (answer.error) throw new DriveError(answer.error.kind, answer.error.message);
    return answer.ok;
  }

  return { call };
}
