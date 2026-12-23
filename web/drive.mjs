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
 * the platform's secure source, the clock and, in a dedicated worker, a
 * blocking transport and a pause: `host.http(head, body, limit)` answers
 * `{status, body}` and throws when no whole answer arrived. Nothing else
 * crosses.
 */
export async function load(wasmBytes, host = {}) {
  let memory = null;
  let ex = null;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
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
      drive_sleep(ms) {
        host.sleep?.(ms);
      },
      drive_http(headPtr, headLen, bodyPtr, bodyLen, limit) {
        let status = 0;
        let body;
        try {
          if (!host.http) throw new Error("this page has no connection to a service");
          const head = JSON.parse(decoder.decode(new Uint8Array(memory.buffer, headPtr, headLen)));
          const sent = new Uint8Array(memory.buffer, bodyPtr, bodyLen).slice();
          const answer = host.http(head, sent, limit);
          status = answer.status;
          body = answer.body;
        } catch (e) {
          status = 0;
          body = encoder.encode(String(e?.message ?? e));
        }
        // The allocation can grow the memory, so views come after it.
        const out = ex.drive_alloc(8 + body.length);
        const view = new DataView(memory.buffer, out, 8);
        view.setUint32(0, status, true);
        view.setUint32(4, body.length, true);
        new Uint8Array(memory.buffer, out + 8, body.length).set(body);
        return out;
      },
    },
  };
  const { instance } = await WebAssembly.instantiate(wasmBytes, imports);
  ex = instance.exports;
  memory = ex.memory;

  function place(bytes) {
    const ptr = ex.drive_alloc(bytes.length);
    new Uint8Array(memory.buffer, ptr, bytes.length).set(bytes);
    return ptr;
  }

  function result(text) {
    const answer = JSON.parse(text);
    if (answer.error) throw new DriveError(answer.error.kind, answer.error.message);
    return answer.ok;
  }

  /** Sends one request and returns its answer, or throws a DriveError. */
  function call(request) {
    const bytes = encoder.encode(JSON.stringify(request));
    // drive_call takes the request memory back.
    const out = ex.drive_call(place(bytes), bytes.length);
    const len = new DataView(memory.buffer).getUint32(out, true);
    const text = decoder.decode(new Uint8Array(memory.buffer, out + 4, len));
    ex.drive_free(out, 4 + len);
    return result(text);
  }

  /**
   * Sends one request with a binary attachment and returns `{ok, data}`,
   * where `data` is the attachment of the answer.
   */
  function callWith(request, input = new Uint8Array(0)) {
    const bytes = encoder.encode(JSON.stringify(request));
    const req = place(bytes);
    const data = place(input);
    const out = ex.drive_call_with(req, bytes.length, data, input.length);
    const len = new DataView(memory.buffer).getUint32(out, true);
    const text = decoder.decode(new Uint8Array(memory.buffer, out + 4, len));
    const size = new DataView(memory.buffer).getUint32(out + 4 + len, true);
    const attachment = new Uint8Array(memory.buffer, out + 8 + len, size).slice();
    ex.drive_free(out, 8 + len + size);
    return { ok: result(text), data: attachment };
  }

  return { call, callWith };
}
