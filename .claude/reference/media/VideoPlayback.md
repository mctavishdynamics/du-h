# Video Playback

## Description

How encrypted video plays and seeks on authorized clients, from a playback proxy or from the original, with every byte verified before a decoder sees it.

## Derivatives

- A poster comes first.
- Every video has a proxy job. A source plays as it is, and its proxy names no pieces, when it is H.264 in MP4 with AAC, MP3 or no audio, or VP8 or VP9 in WebM with Opus, Vorbis or no audio, in 8-bit 4:2:0 colour, at no more than 4 Mbit/s. An H.264 source in another container that meets the other conditions is remuxed. Any other source is transcoded within the ceiling and keyframe interval of [MediaDefaults](./MediaDefaults.md#media-defaults). Native devices use FFmpeg without hardware acceleration.
- A source of high dynamic range is tone-mapped to standard range for the copy. When tone mapping fails, the copy is made without it.
- A proxy is an MP4 file with its index first, cut into pieces that are each a [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) of their own, under the video proxy recipe of [DerivativeRecipes](./DerivativeRecipes.md#derivative-recipes). Every piece has the role `proxy-piece`, and one more sidecar has the role `proxy` and names the pieces in order. The `proxy` sidecar is published last, so a proxy is complete or not there. When the original plays well as it is, it names no pieces.
- The payload of the `proxy` sidecar is the index of the proxy: the duration in milliseconds, and for each piece in order the digest of the complete record of that piece and the length of its payload in bytes. A piece holds at most 2,097,152 bytes of the file, and a reader refuses an index whose piece length is zero or above that bound.
- A client checks a piece before it uses a byte of it: the digest of the record equals the one in the index, the record passes the check that [ProcessingJobs](./ProcessingJobs.md#processing-jobs) gives every derivative, its role is `proxy-piece`, and its payload has the length in the index. A piece that no shown `proxy` sidecar names is never used.
- The device that uploaded a video makes its proxy when no transfer runs, from the local file when that still has the committed digest. A headless client makes the proxies of all others.
- On request a desktop asks for the proxy of every video in a folder and makes all that are missing, also those of videos that a browser uploaded or that are older than proxies.

## Playback

- Index, initialization data, posters and fragments stay encrypted, in independently authenticated pieces sized for seeking. Fragmented MP4 with an encrypted timeline is the format to evaluate for playback through Media Source Extensions; the playback layer of today serves verified byte ranges, for which a plain MP4 is sufficient.
- A trusted playback layer in the client fetches, verifies, decrypts and feeds supported media to the decoder. No standard player gets raw encrypted objects.
- On the web, Media Source Extensions buffer playback and WebCodecs are used where supported. Codec and container support is detected at runtime. Decryption and media work stay off the main thread.
- Buffers are bounded, old media is evicted, and rapid seeks cancel obsolete requests.
- Original playback uses [SparseReads](../archive/SparseReads.md#sparse-reads).
- The loopback address of a desktop serves only programs of the same user of the computer, since others can read the address in the arguments of the player. It closes after 30 minutes without a request, and a connection ends after 10 minutes in which the player takes nothing.
- The player shows the current quality and whether the source or a proxy is playing, and the person can choose the original.

## Fallback

When no client can decode the format, the upload still completes, the processing waits for an authorized endpoint, and the original can be downloaded. No server ever decodes plaintext.

## Not Built Yet

- Each item here is specified and not built, and nothing may claim that it exists.
- A scrub sheet comes with the poster.
- A desktop can make a provisional preview while it uploads the original. It is bound to the pending upload, shown only to clients that label it provisional, and discarded if that version fails or is canceled.
- The proxy has a lower-bandwidth option, and uses hardware acceleration when available.
