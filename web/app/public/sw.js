// Serves verified plaintext to this origin's own player and downloads. A
// page registers a stream under a random token; the worker asks that page
// for one authenticated segment at a time and answers byte ranges. It
// keeps nothing and never touches any other request.

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (e) => e.waitUntil(self.clients.claim()));
self.addEventListener("message", (e) => e.data === "claim" && e.waitUntil(self.clients.claim()));

function ask(client, message) {
  return new Promise((resolve, reject) => {
    const c = new MessageChannel();
    const start = () => setTimeout(() => reject(new Error("the page did not answer")), message.wait ?? 60000);
    let timer = start();
    c.port1.onmessage = (e) => {
      clearTimeout(timer);
      // The page still reads the part: only silence ends the wait.
      if (e.data.wait) {
        timer = start();
        return;
      }
      if (e.data.error) reject(new Error(e.data.error));
      else resolve(e.data);
    };
    client.postMessage(message, [c.port2]);
  });
}

/** The page that owns a token. */
async function owner(token) {
  const pages = await self.clients.matchAll({ type: "window" });
  const found = await Promise.all(
    pages.map((p) => ask(p, { t: "stream", token, wait: 2000 }).then((plan) => ({ p, plan }), () => null)),
  );
  return found.find((f) => f && f.plan.size !== undefined) ?? null;
}

async function serve(request, token) {
  const o = await owner(token);
  if (!o) return new Response("no such stream", { status: 404 });
  const { p, plan } = o;
  let start = 0;
  let end = plan.size;
  // An archive is made while it is sent: it has no middle to begin at.
  const range = !plan.whole && /^bytes=(\d*)-(\d*)$/.exec(request.headers.get("range") ?? "");
  if (range && (range[1] || range[2])) {
    if (range[1]) {
      start = Number(range[1]);
      if (range[2]) end = Math.min(end, Number(range[2]) + 1);
    } else start = Math.max(0, end - Number(range[2]));
    if (start >= end)
      return new Response(null, { status: 416, headers: { "content-range": `bytes */${plan.size}` } });
  }
  const headers = {
    "content-type": plan.contentType || "application/octet-stream",
    "content-length": String(end - start),
    "accept-ranges": plan.whole ? "none" : "bytes",
    "cache-control": "no-store",
    "x-content-type-options": "nosniff",
    "cross-origin-resource-policy": "same-origin",
    // Vault content never runs as a page of this origin.
    "content-security-policy": "default-src 'none'; sandbox",
  };
  if (range) headers["content-range"] = `bytes ${start}-${end - 1}/${plan.size}`;
  if (plan.download)
    headers["content-disposition"] = `attachment; filename*=UTF-8''${encodeURIComponent(plan.name).replace(/['()*]/g, (c) => "%" + c.charCodeAt(0).toString(16))}`;
  // The segment that holds the first byte.
  let index = 0;
  let at = 0;
  while (index < plan.segments.length && at + plan.segments[index] <= start) at += plan.segments[index++];
  let pos = start;
  const body = new ReadableStream(
    {
      async pull(c) {
        if (pos >= end) {
          // A download learns here whether the whole file matched.
          if (plan.download && start === 0 && end === plan.size) await ask(p, { t: "end", token });
          c.close();
          return;
        }
        const { bytes } = await ask(p, { t: "part", token, index });
        const from = pos - at;
        const to = Math.min(bytes.length, end - at);
        c.enqueue(bytes.subarray(from, to));
        pos += to - from;
        at += plan.segments[index++];
      },
      cancel() {
        ask(p, { t: "gone", token, wait: 1000 }).catch(() => {});
      },
    },
    { highWaterMark: 0 },
  );
  return new Response(body, { status: range ? 206 : 200, headers });
}

self.addEventListener("fetch", (e) => {
  const url = new URL(e.request.url);
  if (url.origin !== self.location.origin || !url.pathname.startsWith("/_stream/")) return;
  e.respondWith(serve(e.request, url.pathname.slice("/_stream/".length).split("/")[0]));
});
