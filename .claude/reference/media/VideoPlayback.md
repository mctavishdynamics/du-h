# Video Playback

## Description

How encrypted video plays and seeks on authorized clients, from a playback proxy or from the original, with every byte verified before a decoder sees it.

## Derivatives

- A poster and a scrub sheet come first.
- A desktop can make a provisional preview while it uploads the original. It is bound to the pending upload, shown only to clients that label it provisional, and discarded if that version fails or is canceled.
- A seekable playback proxy is made for incompatible, high-bitrate or often viewed sources, within the ceiling and keyframe interval of [MediaDefaults](./MediaDefaults.md#media-defaults), with a lower-bandwidth option, using hardware acceleration when available. A compatible stream is only remuxed. Native devices use FFmpeg.
- A proxy is an MP4 file with its index first, cut into pieces that are each a [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) of their own. One more sidecar names the pieces in order and is published last, so a proxy is complete or not there. When the original plays well as it is, that sidecar names no pieces.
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
