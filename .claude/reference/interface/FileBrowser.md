# File Browser

## Description

The main view: folders and files of a vault in grid or list, with selection, transfers in place and the preview panel.

## Entry

An unlocked vault is open.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Layout

- A sidebar with vaults, the folder tree, transfers and trash at the top, and storage, devices, settings and lock at its foot, which an owner opens rarely; a recovery marker sits on a vault until its kit is verified.
- A folder of the tree that holds folders unfolds and folds again from its own control.
- A top bar with breadcrumbs, then upload, new folder and search. The view toggle and the filter, used less often, sit at its right end as quieter icon buttons with labels for assistive technology and tooltips.
- The content area in grid or list; the [PreviewPanel](./PreviewPanel.md#preview-panel) opens at the side.
- The columns of the list sort by name, size and modified time, up or down. Folders come first. A small picture takes the same place as an icon, so that names start on one line.
- The list shows name, evidence strip, size, modified time and transfer state. The grid shows thumbnails with the name and a compact evidence strip below.

## Behaviour

- A folder is read whole. Only the visible window plus a modest overscan of rows is drawn and decoded; a 5000-photo folder scrolls without reading originals, through [ImagePreviews](../media/ImagePreviews.md#image-previews).
- Dropping files or folders from the system starts an upload with a preflight before anything is sent. It lists unsupported names, inaccessible entries, duplicate selections and collisions, and on the desktop also links. Relative paths and empty folders are kept. A full quota shows as a blocked transfer that says so.
- Moving opens a dialog that lists the folders and works as [CatalogMutation](../catalog/CatalogMutation.md#catalog-mutation) describes. In a browser, items can also be dragged onto a folder. On the desktop only files of the system can be dropped into the list.
- Name collisions of an upload open the [CollisionDialog](./CollisionDialog.md#collision-dialog).
- Rename opens a dialog with the name; invalid and taken names explain the rule.
- On the desktop a download asks for a destination folder and never replaces a file there. In a browser it goes to the download list of the browser, as [DownloadContract.browser](../transfer/DownloadContract.md#browser) states.
- Items with siblings of the same collision key show the similar names marker.
- The layout adapts down to a single column; the preview becomes an overlay on narrow windows.

## States

```
loading: Skeleton rows or tiles.
empty: This folder is empty, with upload and new folder actions.
partial: Loaded items with a line about items still loading or whose catalog pages failed.
locked: The unlock action; no names visible.
offline: Cached listing marked cached; uploads queue locally.
denied: The folder is outside this device's grant.
failed: The listing error with retry.
```
