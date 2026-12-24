# Decoder Isolation

## Description

How clients run image and video decoders on untrusted content without exposing keys, credentials or the network.

## Rules

- Decoders run in a separate process with no network access, without storage credentials or key material, receiving only the verified plaintext they need.
- Each run has limits on pixel dimensions, decompressed size, memory, time and scratch disk, and is killed when it exceeds one.
- What a decoder leaves is a plain file of bounded size, or it is refused. The page that the PDF tool drew is raw pixels, whose size is checked against its header before another decoder opens it.
- Temporary output is removed after a crash, at the next start at the latest.
- Job details never contain commands, shell fragments, URLs or file system paths; the client builds every decoder invocation itself from a fixed set of recipes.
- A client that cannot run a decoder under these conditions makes no derivative itself and leaves the work to a processing job on another endpoint.
