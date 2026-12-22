# Image Previews

## Description

The encrypted placeholders, thumbnails and large previews that make folders of images fast without reading originals.

## Rules

- Each image gets a compact placeholder, a grid thumbnail and a large preview at the sizes of [MediaDefaults](./MediaDefaults.md#media-defaults), as [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) records.
- The uploading client makes them when it can. Native clients use libvips, applying orientation and colour handling, and prefer an embedded RAW preview where appropriate. Browsers use their image decoders where supported.
- Derivatives drop EXIF and GPS fields that they do not need. The original is never changed.
- Previews are encrypted before they leave the client, and other authorized devices fetch them without the original.
- Small derivatives are packed into bundles only when measurements justify it.
- The service keeps a bounded ciphertext cache. Decrypted previews exist only inside an authorized client, in memory or in a disk cache encrypted with a device-local key, within its budget, and are purged on lock.
- Cache keys include vault, version, recipe, size and scope.
- Scrolling cancels work for items that left the view. A warm folder view reads no original object.
