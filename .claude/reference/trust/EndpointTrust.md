# Endpoint Trust

## Description

What protects the code that sees plaintext: the native clients, the web application delivered to unlocked browsers, and the headless client.

## Rules

- Native releases are signed, updates are verified before they install, dependencies are pinned, and reproducible build instructions are published.
- The unlocked web application has a strict content security policy, loads no third-party script, and does cryptography and media work in isolated workers.
- The service sends the content security policy with every answer of the web client. The page loads script, style, font, image, media, connection, worker and manifest only from its own origin, compiles WebAssembly for the core, reads images and media from blob addresses, and has no base address and submits no form.
- No page of another origin frames the web client. The web client frames only itself: each shared folder of [TeamSharing](../sharing/TeamSharing.md#team-sharing) runs in a page of its own, with keys, worker and queue apart from the own vault.
- The page is isolated: no other page shares its opener, it embeds no content of another origin, it asks browsers to sniff no type, and it sends no referrer.
- Owners may host the web assets themselves, pinned to a version.
- Because a compromised web origin can change the code it serves, setup and the help text recommend separately obtained, signed native tools for recovery and for high-assurance use.
- A headless client on the same host as the service shares the trust of that host's administrator; its setup says so.
- Diagnostics, crash reports and telemetry never contain plaintext, names, paths or keys; there is no analytics in the unlocked application.
