# Image Previews

## Description

The encrypted placeholders, thumbnails and large previews that make folders of images fast without reading originals.

## Rules

- Each image gets the placeholder, thumbnail and preview roles of the image previews recipe of [DerivativeRecipes](./DerivativeRecipes.md#derivative-recipes), at the size that each role has, as [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) records.
- The uploading client makes them when it can. Native clients use libvips, applying orientation and colour handling, and prefer an embedded RAW preview where appropriate. Browsers use their image decoders where supported.
- Derivatives drop EXIF and GPS fields that they do not need. The original is never changed.
- Previews are encrypted before they leave the client, and other authorized devices fetch them without the original.
- Small derivatives are packed into bundles only when measurements justify it.
- The service keeps a bounded ciphertext cache. Decrypted previews exist only inside an authorized client, in memory or in a disk cache encrypted with a device-local key, within its budget, and are purged on lock.
- A client asks for the one size that it shows, not for every derivative of a version. A browser keeps the encrypted previews that it fetched in a bounded cache, verifies them again each time it opens them, and drops them when the owner forgets the device.
- Cache keys include vault, version, recipe, size and scope.
- Scrolling cancels work for items that left the view. A warm folder view reads no original object.
