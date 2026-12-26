# Decoder Isolation

## Description

How clients run image and video decoders, and what extracts the fields of a file for the search, on untrusted content without exposing keys, credentials or the network.

## Rules

- Decoders run in a separate process with no network access, without storage credentials or key material, receiving only the verified plaintext they need.
- A process that reads a file of a person never has access to a graphics driver. An encoder on a graphics chip runs in a sandbox of its own, with that chip and without the file, and gets raw pictures only.
- A decoder that plays a video needs to go back and forth in it. It gets the verified bytes of that one version through a socket in its folder, by a bridge that runs beside it in the same sandbox, and has no other way out. The limits of time count the work of the processor, since a person may watch for hours.
- In a browser the decoder is a WebAssembly module in a worker of its own. It reaches only its own memory and the verified ranges of the one file that the page hands to it, never a key, and it ends with the playback. Files whose pictures have more than 36 million pixels are refused.
- Each run has limits on pixel dimensions, decompressed size, memory, time and scratch disk, and is killed when it exceeds one.
- What a decoder leaves is a plain file of bounded size, or it is refused. The page that the PDF tool drew is raw pixels, whose size is checked against its header before another decoder opens it.
- Extraction follows the same rules as a decoder. What it leaves is text of bounded size, which the client reads as data. An archive inside a document is read only up to a limit of decompressed bytes.
- Temporary output is removed after a crash, at the next start at the latest.
- Job details never contain commands, shell fragments, URLs or file system paths; the client builds every decoder invocation itself from a fixed set of recipes.
- A client that cannot run a decoder under these conditions makes no derivative itself and leaves the work to a processing job on another endpoint.
