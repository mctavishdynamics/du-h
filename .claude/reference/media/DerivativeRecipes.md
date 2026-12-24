# Derivative Recipes

## Description

The fixed set of recipes that every client makes derivatives from, with the identifier, version and output roles of each.

## Image Previews

### Identifier

`image-previews`

### Version

1

### Roles

- `placeholder`
- `thumbnail`
- `preview`

## Video Poster

### Identifier

`video-poster`

### Version

1

### Roles

- `placeholder`
- `thumbnail`
- `poster`

## Video Proxy

### Identifier

`video-proxy`

### Version

1

### Roles

- `proxy`
- `proxy-piece`

## Rules

- Every derivative is a [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) that names the identifier and version of one of these recipes and one of its roles.
- The placeholder, thumbnail, preview and poster roles are pictures whose longer edge is the size of the role, and a picture smaller than its role size is never enlarged. The placeholder role has 32 pixels, the thumbnail role 320, and the preview and poster roles 1600.
- A file whose name ends in `jpg`, `jpeg`, `png`, `webp`, `gif`, `bmp`, `tif` or `tiff`, or whose content type hint in [VersionManifest](../archive/VersionManifest.md#version-manifest) starts with `image/`, gets the image previews recipe. A file whose name ends in `mp4`, `m4v`, `mov`, `mkv`, `webm` or `avi`, or whose content type hint starts with `video/`, gets the video poster recipe, and the video proxy recipe for a proxy. Any other file gets no derivative, and its original stays downloadable.
