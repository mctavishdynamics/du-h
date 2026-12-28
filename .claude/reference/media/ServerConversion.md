# Server Conversion

## Description

How a person lets the server convert one video or one song while they play it on a slow connection. What is said of a video holds for a song too, where the part about songs says nothing else. Only here, and for a ZIP file under [RemoteDownload](../transfer/RemoteDownload.md#remote-download), does a program of the server hold a key of a vault. It needs the permission of the person for each video, and nothing of it is kept.

## Permission

- It is off on every server until its operator switches it on. A deployment without a converter behaves as if this did not exist, and the clients offer nothing.
- The player asks when the person chooses a quality that has no stored copy, for one version of one video. The person agrees in words that say that the server can read this video meanwhile. No setting, no device and no server agrees for them, and the next video asks again.
- The grant holds the version key of that version, as [KeyRoles](../keys/KeyRoles.md#key-roles) names it, the digest of the manifest of that version, and a fresh public key for the answers. It never holds a scope access key, a catalog key, a signing key or a name of a folder.
- A device that may read the version under [CapabilityMatrix](../trust/CapabilityMatrix.md#capability-matrix) can give it. The service checks this before it passes the grant on.

## Converter

- The converter is a program and a container of its own. It has no database, no credential of a storage, no volume and no way to the internet. It reaches the service only.
- It makes a key pair in memory when it starts, and a grant is encrypted for it. The service relays the grant, the pieces and the encrypted records, and can open none of them.
- It reads the manifest and the encrypted objects of that one version through a ticket of the service that ends with the conversion, and verifies each range as every reader does before FFmpeg gets it. FFmpeg runs under [DecoderIsolation](./DecoderIsolation.md#decoder-isolation) and never sees the key.
- The key, the video and the result exist only in memory. The container has no swap, writes no core dump, and keeps its scratch folder in memory. No log names a key, a file or what is in it.
- The result is a stream of pieces of fragmented MP4 with H.264 and AAC, each encrypted for the client that asked. In each piece the pictures and the sound of one moment lie beside each other, so that a player that reads only a little ahead has both. It is no derivative: it is never stored and has no signature.

## Playing

- The quality is a height of 720 or 360 lines, and no more than the source has. A change between the two needs no second permission while the server converts this version. After the original was chosen, the client asks again. The bitrates are those of the streaming copies.
- The client asks for one piece after the other from a place on. A jump starts the conversion anew at that place. The converter works only a few pieces ahead and then waits.
- The client keeps up to about half a minute ready ahead, so that a slow answer does not interrupt the sound. When nothing is ready any more, a desktop collects a few pieces before it goes on.
- The player shows all the time that the server converts and can read the video. It ends when the person leaves the video or chooses the original.

## Songs

- An audio file has one smaller form: only its sound, as AAC with 128 kbit/s in fragmented MP4, whatever its own form is. A cover in the file is not sent.
- It comes in pieces of about two seconds, so the first sound waits for no more of the file than the server reads for itself. An original is verified in whole encrypted objects of up to some megabytes, and the first of them has to arrive before anything sounds.
- The person agrees for each song, in the same words. The next song asks again.
- A song counts among the conversions of the server as a video does.

## End

- The converter forgets the key and all that it made when the player stops, another video starts, the device locks, no request comes for 3 minutes, or 6 hours have passed. A restart forgets everything.
- A server converts at most 2 videos at a time, and one for each device. One more is refused with converterBusy, and nothing waits.

## Limits

- Whoever controls the server while it converts can read the key and the video. That the key is forgotten is a property of this program, which nobody can prove from outside.
- A version key never changes. Someone who copied it can open the encrypted objects of that version for as long as they have them, also after the permission ended. It opens no other version and no other file.
- The clients say this in plain words before the person agrees.
