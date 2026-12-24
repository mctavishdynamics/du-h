# Derivative Recipes

## Description

The fixed set of recipes that every client makes derivatives from, with the identifier, version and output roles of each.

## Image Previews

### Identifier

`image-previews`

### Version

2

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

## Pdf Previews

### Identifier

`pdf-previews`

### Version

1

### Roles

- `placeholder`
- `thumbnail`
- `preview`

## Video Proxy

### Identifier

`video-proxy`

### Version

1

### Roles

- `proxy`
- `proxy-piece`

## Video Proxy Low

### Identifier

`video-proxy-low`

### Version

1

### Roles

- `proxy-low`
- `proxy-low-piece`

## Video Scrub

### Identifier

`video-scrub`

### Version

1

### Roles

- `scrub`

## Content Index

### Identifier

`content-index`

### Version

1

### Roles

- `index`

## Rules

- Every derivative is a [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) that names the identifier and version of one of these recipes and one of its roles.
- The placeholder, thumbnail, preview and poster roles are pictures whose longer edge is the size of the role, and a picture smaller than its role size is never enlarged. The placeholder role has 32 pixels, the thumbnail role 320, and the preview and poster roles 1600.
- The file name decides the recipe, and the content type hint in [VersionManifest](../archive/VersionManifest.md#version-manifest) where the name says nothing. A picture, also one of a phone or the RAW file of a camera, gets the image previews recipe, a PDF gets the PDF previews recipe, and a video gets the video poster recipe, the video scrub recipe for a scrub sheet, and the video proxy and video proxy low recipes for its copies. Any other file gets no picture and no copy, and its original stays downloadable.
- A file whose kind the content fields of search cover gets the content index recipe beside the others.
- A derivative of the first version of the image previews recipe still shows until a newer one exists. A result of any other older version does not.
