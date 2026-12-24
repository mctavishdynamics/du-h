# File Browser

## Description

The main view: folders and files of a vault in grid or list, with selection, transfers in place and the preview panel.

## Entry

An unlocked vault is open.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Layout

- A sidebar with vaults, the folder tree, transfers and trash at the top, and storage, devices, settings and lock at its foot, which an owner opens rarely; a recovery marker sits on a vault until its kit is verified.
- Back and Forward lead through folders, searches and surfaces to the row that was selected, with buttons before the path, Alt with an arrow key and the side buttons of the mouse. A lock clears the way.
- The path always shows the vault and the open folder; what is between them folds into a menu when it is long.
- A top bar with breadcrumbs, then upload, new folder and search. The view toggle and the filter, used less often, sit at its right end as quieter icon buttons with labels for assistive technology and tooltips.
- The content area in grid or list; the [PreviewPanel](./PreviewPanel.md#preview-panel) opens at the side.
- The columns of the list sort by name, size and modified time, up or down. Folders come first. A small picture takes the same place as an icon, so that names start on one line.
- The list shows name, evidence strip, size, modified time and transfer state. The grid shows thumbnails with the name and a compact evidence strip below.

## Behaviour

- Content pages by stable cursor. Only the visible window plus a modest overscan of rows loads and decodes; a 5000-photo folder scrolls without reading originals, through [ImagePreviews](../media/ImagePreviews.md#image-previews).
- Dropping files or folders from the system starts an upload with preflight that lists unsupported names, inaccessible entries, links, quota, duplicate selections and collisions before anything is sent; relative paths and empty folders are kept. The files go to the folder that was open, or under the pointer, when they were dropped. While a file is dragged, a hint that stays in view names that folder, and a folder row under the pointer is marked. Until the first file is queued, a tray says what is being prepared, with a way to stop.
- While search results show, nothing can be added, and the results say
- so: they are not one folder.
- An action reaches only selected items that are in view. Another query or folder clears the selection.
- A moved item goes back with Undo in the message when all came from one folder.
- Dragging items onto a folder moves them as [CatalogMutation](../catalog/CatalogMutation.md#catalog-mutation) describes; a move to another scope or storage placement asks for confirmation.
- Name collisions open the [CollisionDialog](./CollisionDialog.md#collision-dialog).
- Rename edits the name in place; invalid names explain the rule.
- Downloads ask for a destination and a collision policy and show the space needed.
- Items with siblings of the same collision key show the similar names marker; conflict siblings show a conflict marker.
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
