# Video Playback

## Description

How encrypted video plays and seeks on authorized clients, from a playback proxy or from the original, with every byte verified before a decoder sees it.

## Derivatives

- A poster and a scrub sheet come first.
- A poster is a frame one second into the video, or the first frame when the video is shorter.
- A desktop can make a provisional preview while it uploads the original. It is bound to the pending upload, shown only to clients that label it provisional, and discarded if that version fails or is canceled.
- A seekable playback proxy is made for incompatible, high-bitrate or often viewed sources, within the ceiling and keyframe interval of [MediaDefaults](./MediaDefaults.md#media-defaults), with a lower-bandwidth option, using hardware acceleration when available. A compatible stream is only remuxed. Native devices use FFmpeg.
- A source of high dynamic range is tone-mapped to standard range for the copy. When tone mapping fails, the copy is made without it.
- A proxy is an MP4 file with its index first, cut into pieces that are each a [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) of their own, under the video proxy recipe of [DerivativeRecipes](./DerivativeRecipes.md#derivative-recipes). Every piece has the role `proxy-piece`, and one more sidecar has the role `proxy` and names the pieces in order. The `proxy` sidecar is published last, so a proxy is complete or not there. When the original plays well as it is, it names no pieces.
- The payload of the `proxy` sidecar is the index of the proxy: the duration in milliseconds, and for each piece in order the digest of the complete record of that piece and the length of its payload in bytes. A piece holds at most 2,097,152 bytes of the file, and a reader refuses an index whose piece length is zero or above that bound.
- A client checks a piece before it uses a byte of it: the digest of the record equals the one in the index, the record passes the check that [ProcessingJobs](./ProcessingJobs.md#processing-jobs) gives every derivative, its role is `proxy-piece`, and its payload has the length in the index. A piece that no shown `proxy` sidecar names is never used.
- The device that uploaded a video makes its proxy when no transfer runs, from the local file when that still has the committed digest. A headless client makes the proxies of all others.
- On request a desktop asks for the proxy of every video in a folder and makes all that are missing, also those of videos that a browser uploaded or that are older than proxies.

## Playback

- Index, initialization data, posters and fragments stay encrypted, in independently authenticated pieces sized for seeking. Fragmented MP4 with an encrypted timeline is the format to evaluate for playback through Media Source Extensions; the playback layer of today serves verified byte ranges, for which a plain MP4 is sufficient.
- A trusted playback layer in the client fetches, verifies, decrypts and feeds supported media to the decoder. No standard player gets raw encrypted objects.
- The desktop serves the verified plaintext to a local player as byte ranges. It reads the checked pieces of a copy, or it authenticates each window of the original before any byte of it is served.
- On the web, Media Source Extensions buffer playback and WebCodecs are used where supported. Codec and container support is detected at runtime. Decryption and media work stay off the main thread.
- Buffers are bounded, old media is evicted, and rapid seeks cancel obsolete requests.
- Original playback uses [SparseReads](../archive/SparseReads.md#sparse-reads).
- The player shows the current quality and whether the source or a proxy is playing, and the person can choose the original.

## Fallback

When no client can decode the format, the upload still completes, the processing waits for an authorized endpoint, and the original can be downloaded. No server ever decodes plaintext.
