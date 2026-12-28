# Video Playback

## Description

How encrypted video and sound play and seek on authorized clients, from a playback proxy or from the original, with every byte verified before a decoder sees it.

## Derivatives

- A poster comes first.
- A scrub sheet comes with the poster, as a job of its own, since it reads the whole video. It holds small pictures at even steps, side by side in rows of ten in one JPEG, with a longer edge of 160 pixels each: one for every 1 second of a short video, and never more than 100. Picture n shows the video at n steps. The payload names the duration, the step, the columns and the number of pictures, and a reader refuses measures outside these bounds. A video that does not tell its length has a sheet without pictures, and the clients offer no places in it.
- The clients show the picture of the place that a person points to, and play from it. Without a sheet the player works as before.
- A video has several jobs. A device keeps the verified source of one job in its scratch folder for the next job of the same version, and removes it when a job of another version comes, no job waits, or the device locks.
- Every video has a proxy job. A source plays as it is, and its proxy names no pieces, when it is H.264 in MP4 with AAC, MP3 or no audio, or VP8 or VP9 in WebM with Opus, Vorbis or no audio, in 8-bit 4:2:0 colour, at no more than 4 Mbit/s. An H.264 source in another container that meets the other conditions is remuxed. Any other source is transcoded within the ceiling and keyframe interval of [MediaDefaults](./MediaDefaults.md#media-defaults). Native devices use FFmpeg.
- A video gets a second copy for a slow connection, made by the same rules with a height of at most 360 pixels and 0.5 Mbit/s. A source that needs no more than 1 Mbit/s and is in a form that every client plays has no pieces there either. It is a recipe with roles of its own, `proxy-low` and `proxy-low-piece`, so a client that does not know it never takes it for the other copy.
- The pictures of a copy are encoded on a graphics chip, NVENC or VA-API, only where that chip made a right video of a test picture on this computer first. The result has the measures of the same plan, and the device checks its size, length and form before it publishes it. When the chip fails or makes something else, the software makes the copy in the same job, so the chip never changes what is shown beyond the small differences of any encoder. An owner can keep the chip out of it with the environment setting DRIVE_HARDWARE.
- The process that decodes a video never has a graphics chip. It hands raw pictures in one fixed format to a second sandboxed process, which holds the chip and never sees the file.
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
- When a browser refuses an original, or plays it without its sound, the page takes it apart itself: it reads the same verified ranges and puts the tracks into fragmented MP4 in memory, which plays through Media Source Extensions. A track that the browser can decode stays unchanged. FFmpeg, compiled to WebAssembly, opens containers that the page does not know otherwise and decodes any other track, and the encoder of the browser makes it into a form that the browser plays, with pictures no wider than 1280 pixels. So most files play without a stored copy and without another device.
- The page keeps at most about half a minute ready ahead, starts anew at the key picture before a place that is not ready, and keeps nothing of what it made. FFmpeg loads only when a file needs it. The service sees only requests for encrypted ranges, as for every original.
- The page says what it does: that it repacks, that it converts the pictures or only the sound, and that a sound cannot play. When the computer converts more slowly than the video plays, the page says so and names the smaller copy.
- The loopback address of a desktop serves only programs of the same user of the computer, since others can read the address in the arguments of the player. It closes after 30 minutes without a request, and a connection ends after 10 minutes in which the player takes nothing.
- Every client has the same player. A deck lies below the pictures and covers nothing of them. It holds the time of the video, play and pause, mute and the volume, the place and the length, what plays, the quality, and the whole screen. It is the same before a video plays and while it plays, and nothing in it comes or goes.
- The time of the video is a row of its own small pictures, from the scrub sheet. What is over is bright and what is to come is darker. The place under the pointer shows larger with its time. A press goes there, and starts the video there when it does not play yet. While there is no sheet, or too little room, the time is a plain line that works the same way.
- Over the whole screen the deck lies on the pictures, and goes away while the video plays and nothing moves for three seconds.
- In the deck is one choice of quality in every client: the original, 720 lines and 360 lines. The one that plays is marked, and one line beside it says what plays, from where, and whether the server can read it. The person chooses only the quality, and the client finds the way to it: a stored copy plays when there is one, and otherwise the client asks whether the server may convert the video under [ServerConversion](./ServerConversion.md#server-conversion).
- All three are there for every video, also before it plays. A quality that cannot be had now is shown and cannot be chosen, with the
- reason: there is no copy yet and no server converts, or the original
- is as small already. A change of the quality goes on at the same place.
- A browser that says that its person saves data, or that its line is slow, starts with the small copy. Where the copy that is asked for does not exist yet, the next larger form plays.

## Sound

- An audio file plays in the same place and with the same deck as a video, on the web and in the desktop window: the time as a plain line, play and pause, mute and the volume, the place and the length, and what plays. In the place of the pictures is the sign of a sound. It has no key for the whole screen.
- The quality is the original or 128 kbit/s. The original plays unless the person chooses the other, which has no stored copy: the server converts the song under [ServerConversion](./ServerConversion.md#server-conversion), after the same question as for a video. It begins sooner on a slow connection. Where no server converts, it is shown and cannot be chosen, with the reason.
- A file is known as sound by its name: MP3, M4A, AAC, FLAC, WAV, AIFF, Ogg, Opus, WMA and Matroska audio. A picture inside it, such as a cover, is no video.
- Every byte is verified before a decoder sees it, by the same way as for the original of a video.
- A browser plays what it knows. What it refuses, the page repacks or converts as it does for the sound of a video. Where that is not possible either, the page says so and offers the download.
- In the desktop window the sound leads by itself, since there are no pictures to wait for. No more than about a minute of it is decoded ahead, however long the file is.

## Desktop Player

- The desktop window plays a video itself, in the place of its preview and over the whole window, so no other program opens. It asks for the same loopback address as every local player and never gets a key.
- FFmpeg decodes in the sandbox of [DecoderIsolation](./DecoderIsolation.md#decoder-isolation). It has no
- network: a bridge in the sandbox passes its requests to the window,
- which passes them to that one address. It hands out raw pictures and sound, and the window draws and plays them.
- The time of the pictures leads and the sound follows it. When the connection is too slow, both wait, and the player says that it loads. Without a device for sound the pictures play alone, and the player says so.
- Pictures are decoded no larger than 1920 by 1080 pixels, and only a few are held ahead.
- It stops when another item is selected, another page opens, the window closes or the device locks.
- Another program can still play the video on request. It does so by itself where the window cannot: on a system whose sandbox has no bridge, which today is every system but Linux, without FFmpeg or a sandbox, and for a file that the decoder refuses.

## Fallback

When no client can decode the format, the upload still completes, the processing waits for an authorized endpoint, and the original can be downloaded. No server decodes plaintext, except one video or song at a time that a person lets it convert under [ServerConversion](./ServerConversion.md#server-conversion).

## While Uploading

- While a desktop uploads a picture, a video or a PDF for longer than a few seconds, and it can make previews, it makes one small picture of the local file and publishes it as the provisional preview of [MediaSidecar.provisional](../archive/MediaSidecar.md#provisional). No failure of it stops or delays the upload, and a browser makes none.
- The other devices show it in the open folder beside the files, never as one of them, with the name, the size, the device that uploads and the words that it is provisional and not saved yet. The command line lists the same on request. The device that uploads shows its own uploads as transfers.
- It is gone from every client once the upload is saved, canceled, failed, stopped for a decision or expired. The saved version then gets its own previews, made from the committed bytes.
