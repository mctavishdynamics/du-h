# Video Playback

## Description

How encrypted video plays and seeks on authorized clients, from a playback proxy or from the original, with every byte verified before a decoder sees it.

## Derivatives

- A poster and a scrub sheet come first.
- A desktop can make a provisional preview while it uploads the original. It is bound to the pending upload, shown only to clients that label it provisional, and discarded if that version fails or is canceled.
- A seekable playback proxy is made for incompatible, high-bitrate or often viewed sources, within the ceiling and keyframe interval of [MediaDefaults](./MediaDefaults.md#media-defaults), with a lower-bandwidth option, using hardware acceleration when available. A compatible stream is only remuxed. Native devices use FFmpeg.

## Playback

- Index, initialization data, posters and fragments stay encrypted, in independently authenticated pieces sized for seeking. Fragmented MP4 with an encrypted timeline is the format to evaluate.
- A trusted playback layer in the client fetches, verifies, decrypts and feeds supported media to the decoder. No standard player gets raw encrypted objects.
- On the web, Media Source Extensions buffer playback and WebCodecs are used where supported. Codec and container support is detected at runtime. Decryption and media work stay off the main thread.
- Buffers are bounded, old media is evicted, and rapid seeks cancel obsolete requests.
- Original playback uses [SparseReads](../archive/SparseReads.md#sparse-reads).
- The player shows the current quality and whether the source or a proxy is playing.

## Fallback

When no client can decode the format, the upload still completes, the processing waits for an authorized endpoint, and the original can be downloaded. No server ever decodes plaintext.
