# Image Previews

## Description

The encrypted placeholders, thumbnails and large previews that make folders of images fast without reading originals.

## Rules

- Transparent parts of an image are white in its previews. The first version of the recipe made them black; such a preview still shows, and a client that may derive makes it again when it is looked at.
- Each image gets a compact placeholder, a grid thumbnail and a large preview, the roles of [DerivativeRecipes](./DerivativeRecipes.md#derivative-recipes) at the sizes of [MediaDefaults](./MediaDefaults.md#media-defaults), as [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) records.
- The uploading client makes them when it can. Native clients use FFmpeg in its sandbox, turn the picture as it is meant to be seen, and read the photos of phones in HEIC and AVIF, also those stored in tiles. Browsers use their image decoders where supported and otherwise ask another device.
- The preview of a camera RAW file, such as CR2, CR3, NEF, ARW, DNG, RAF, ORF or RW2, is the largest JPEG that the camera put inside, turned as the camera noted. The data of the sensor is never decoded. A file without such a picture says that it has no preview.
- The preview of a PDF is a picture of its first page, a recipe of its own. A desktop or headless client draws it with pdftoppm of Poppler, in the sandbox of [DecoderIsolation](./DecoderIsolation.md#decoder-isolation), where that is installed; other clients leave the job for one that has it. A client without the tool says so instead of waiting: the browser shows the pages, and the package poppler-utils makes previews on this computer.
- A PDF that is broken, asks for a password, or takes more than the limits has no preview, and the client says so.
- A desktop looks once for the previews that the first version made wrong and makes them again. A job of an earlier version of a recipe that still waits is done with the present one.
- The previews of an upload are due from the moment that it is complete. A stop, a lock or an absent service does not lose them. After five failed tries the client gives up, and a person can ask for them.
- On request a desktop makes the missing previews of all pictures and videos in a folder.
- When the device locks, the decoder ends and its plaintext is removed within two seconds.
- Derivatives drop EXIF and GPS fields that they do not need. The original is never changed.
- Previews are encrypted before they leave the client, and other authorized devices fetch them without the original.
- Small derivatives are packed into bundles only when measurements justify it.
- The service keeps a bounded ciphertext cache. Decrypted previews exist only inside an authorized client, in memory or in a disk cache encrypted with a device-local key, within its budget, and are purged on lock.
- A client asks for the one size that it shows, not for every derivative of a version. A browser keeps the encrypted previews that it fetched in a cache of about 4000 entries, verifies them again each time it opens them, and drops them when the owner forgets the device.
- Cache keys include vault, version, recipe, size and scope.
- Scrolling cancels work for items that left the view. A warm folder view reads no original object.
