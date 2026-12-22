// The client-only browser writer page. It drives the client core through
// drive.mjs and keeps the store in memory until the owner saves it.

import { load, toBase64, fromBase64 } from "./drive.mjs";

const $ = (id) => document.getElementById(id);
const drive = await load(await (await fetch("./drive_web.wasm")).arrayBuffer());
const call = drive.call;

function say(id, text, tone = "") {
  const el = $(id);
  el.textContent = text;
  el.className = `status ${tone}`;
}

function enable(section, on = true) {
  $(section).setAttribute("aria-disabled", on ? "false" : "true");
  for (const el of $(section).querySelectorAll("input, button")) el.disabled = !on;
}

function download(name, bytes, type) {
  const url = URL.createObjectURL(new Blob([bytes], { type }));
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

// A zip archive without compression: ciphertext does not compress.
const CRC = new Uint32Array(256).map((_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
function crc32(bytes) {
  let c = 0xffffffff;
  for (const b of bytes) c = CRC[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function zip(files) {
  const enc = new TextEncoder();
  const parts = [];
  const central = [];
  let offset = 0;
  for (const [name, data] of files) {
    const n = enc.encode(name);
    const crc = crc32(data);
    const local = new DataView(new ArrayBuffer(30));
    local.setUint32(0, 0x04034b50, true);
    local.setUint16(4, 20, true);
    local.setUint16(6, 0x0800, true); // UTF-8 names
    local.setUint32(14, crc, true);
    local.setUint32(18, data.length, true);
    local.setUint32(22, data.length, true);
    local.setUint16(26, n.length, true);
    parts.push(new Uint8Array(local.buffer), n, data);
    const cd = new DataView(new ArrayBuffer(46));
    cd.setUint32(0, 0x02014b50, true);
    cd.setUint16(4, 20, true);
    cd.setUint16(6, 20, true);
    cd.setUint16(8, 0x0800, true);
    cd.setUint32(16, crc, true);
    cd.setUint32(20, data.length, true);
    cd.setUint32(24, data.length, true);
    cd.setUint16(28, n.length, true);
    cd.setUint32(42, offset, true);
    central.push(new Uint8Array(cd.buffer), n);
    offset += 30 + n.length + data.length;
  }
  const size = central.reduce((s, p) => s + p.length, 0);
  const end = new DataView(new ArrayBuffer(22));
  end.setUint32(0, 0x06054b50, true);
  end.setUint16(8, files.length, true);
  end.setUint16(10, files.length, true);
  end.setUint32(12, size, true);
  end.setUint32(16, offset, true);
  return new Blob([...parts, ...central, new Uint8Array(end.buffer)]);
}

function showTree() {
  const { entries } = call({ op: "list" });
  const lines = entries
    .filter((e) => !e.trashed)
    .map((e) => (e.kind === "folder" ? `${e.path}/` : `${e.path}  (${e.versions.length} version${e.versions.length === 1 ? "" : "s"})`));
  $("tree").textContent = lines.join("\n") || "(empty)";
  $("tree").hidden = false;
}

// The store lives only in this page until it is saved.
let unsaved = false;

$("create-btn").onclick = () => {
  try {
    const { vaultId } = call({ op: "create", label: $("label").value || "browser", location: "browser" });
    unsaved = true;
    say("create-status", `Created vault ${vaultId}. Key generation is done.`, "ok");
    enable("create", false);
    enable("kit");
  } catch (e) {
    say("create-status", e.message, "bad");
  }
};

$("kit-btn").onclick = () => {
  try {
    const passphrase = $("kit-pass").value || undefined;
    say("kit-status", passphrase ? "Protecting the kit with the passphrase…" : "");
    const { text } = call({ op: "exportKit", passphrase });
    download("vault.kit", text, "text/plain");
    say("kit-status", "Saved vault.kit. Copy it somewhere apart from this device.", "ok");
    enable("kit", false);
    enable("verify");
    enable("files");
  } catch (e) {
    say("kit-status", e.message, "bad");
  }
};

$("verify-btn").onclick = async () => {
  const file = $("kit-file").files[0];
  if (!file) return say("verify-status", "Choose the kit file first.", "bad");
  try {
    say("verify-status", "Verifying…");
    call({ op: "verifyKit", kit: await file.text(), passphrase: $("verify-pass").value || undefined });
    say("verify-status", "The kit opens this vault and the reader restored the probe with the kit alone: recovery is ready.", "ok");
    $("recovery-marker").textContent = "Recovery is ready.";
    $("recovery-marker").className = "ok";
    enable("verify", false);
  } catch (e) {
    say("verify-status", `Recovery is not ready: ${e.message}`, "bad");
  }
};

async function upload(fileList) {
  const files = [...fileList];
  if (!files.length) return;
  // Parents before children: folders from relative paths, then files.
  const dirs = new Set();
  const entries = [];
  for (const f of files) {
    const parts = (f.webkitRelativePath || f.name).split("/");
    for (let i = 1; i < parts.length; i++) {
      const d = parts.slice(0, i).join("/");
      if (!dirs.has(d)) {
        dirs.add(d);
        entries.push({ path: d, dir: true, mtimeNs: f.lastModified * 1e6 });
      }
    }
  }
  entries.sort((a, b) => a.path.split("/").length - b.path.split("/").length);
  for (const f of files) {
    entries.push({
      path: f.webkitRelativePath || f.name,
      data: toBase64(new Uint8Array(await f.arrayBuffer())),
      mtimeNs: f.lastModified * 1e6,
    });
  }
  try {
    say("files-status", "Encrypting…");
    const r = call({ op: "upload", dest: "/", entries });
    unsaved = true;
    say("files-status", `${r.files} files, ${r.newVersions} new versions, ${r.folders} folders in revision ${r.revision}.`, "ok");
    showTree();
  } catch (e) {
    say("files-status", e.message, "bad");
  }
}
$("pick").onchange = (e) => upload(e.target.files);
$("pick-dir").onchange = (e) => upload(e.target.files);

$("save-btn").onclick = () => {
  const objects = call({ op: "objects" });
  const files = Object.entries(objects).map(([k, v]) => [`store/${k}`, fromBase64(v)]);
  download("store.zip", zip(files), "application/zip");
  unsaved = false;
};

window.addEventListener("beforeunload", (e) => {
  if (unsaved) e.preventDefault();
});

// ?selftest runs the whole flow without the owner, for headless checks.
if (new URLSearchParams(location.search).has("selftest")) {
  const out = $("selftest");
  out.hidden = false;
  try {
    call({ op: "create", label: "self test", location: "browser" });
    const { text } = call({ op: "exportKit", workFactor: 10 });
    call({ op: "verifyKit", kit: text });
    const data = new TextEncoder().encode("hello from a real browser\n");
    call({ op: "upload", dest: "/", entries: [{ path: "hello.txt", data: toBase64(data), mtimeNs: 0 }] });
    const read = call({ op: "read", kit: text, objects: call({ op: "objects" }) });
    const f = read.files.find((x) => x.path === "/hello.txt");
    const want = call({ op: "blake3", data: toBase64(data) }).digest;
    const ok = f && f.digest === want && read.findings.length === 0;
    out.textContent = ok ? "SELFTEST PASS" : `SELFTEST FAIL ${JSON.stringify(read)}`;
    out.className = ok ? "ok" : "bad";
  } catch (e) {
    out.textContent = `SELFTEST FAIL ${e.message}`;
    out.className = "bad";
  }
  // A headless runner reads the result from the server log of this page.
  fetch(`./selftest-result?${encodeURIComponent(out.textContent.slice(0, 300))}`).catch(() => {});
}
