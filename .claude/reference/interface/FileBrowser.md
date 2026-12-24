# File Browser

## Description

The main view: folders and files of a vault in grid or list, with selection, transfers in place and the preview panel.

## Entry

An unlocked vault is open.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Layout

- A sidebar with vaults, the folder tree, recent files, transfers and trash at the top, and storage, devices, settings and lock at its foot, which an owner opens rarely; a recovery marker sits on a vault until its kit is verified.
- The folder tree keeps its height while the pointer is on an entry below it, so that a change of the folders moves no entry away under a click.
- Back and Forward lead through folders, searches and surfaces to the row that was selected, with buttons before the path, Alt with an arrow key and the side buttons of the mouse. A lock clears the way.
- The path always shows the vault and the open folder; what is between them folds into a menu when it is long.
- A top bar with breadcrumbs, then upload, new folder and search. The view toggle, used less often, sits at its right end as a quieter icon button with a label for assistive technology and a tooltip.
- The content area in grid or list; the [PreviewPanel](./PreviewPanel.md#preview-panel) opens at the side.
- The columns of the list sort by name, size and modified time, up or down. Folders come first. The client remembers the order, and while the vault is open the scroll position and the focused item of each folder. A small picture takes the same place as an icon, so that names start on one line.
- The list shows name, evidence strip, size, modified time and transfer state. The grid shows thumbnails with the name below, and the compact evidence strip on a line of its own under the name.
- A long name is cut in its middle, so that its end and its extension show; its whole text is in a tooltip and in the preview panel.
- The open folder has its whole name in the breadcrumbs, then its parent. The folders between the top and the parent are in a menu; a narrow window shows the menu and the open folder only.
- Widths follow the text size. When a name would have less than 12 times the text size, the modified time leaves the list.

## Behaviour

- A folder of the vault is read whole from the verified catalog. Only the visible window plus a modest overscan of rows is drawn and decoded; a 5000-photo folder scrolls without reading originals, through [ImagePreviews](../media/ImagePreviews.md#image-previews).
- Dropping files or folders from the system starts an upload with preflight that lists unsupported names, inaccessible entries, links, quota, duplicate selections and collisions before anything is sent; relative paths and empty folders are kept. The files go to the folder that was open, or under the pointer, when they were dropped. While a file is dragged, a hint that stays in view names that folder, and a folder row under the pointer is marked. Until the first file is queued, a tray says what is being prepared, with a way to stop.
- While search results show, nothing can be added, and the results say
- so: they are not one folder.
- An action reaches only selected items that are in view. Another query or folder clears the selection.
- A moved item goes back with Undo in the message when all came from one folder. Ctrl+Z does the same while the message shows.
- The menu key and Shift+F10 open the menu of the row that the keyboard is on.
- The folders of a drop are made in one signed revision.
- A file on its way shows in its folder from the start, dimmed, with its state or reason and how much has arrived. It cannot be selected.
- No row moves away under the pointer because an upload ends. While the pointer is over the list, a file that arrived takes the place that got free among the files on their way, or follows the last row. When the pointer has left, all are in their order. A finger counts as the pointer while it touches the list and a moment longer.
- A folder, or more than one item, downloads as one ZIP file without compression, with its empty folders and times. Every file is compared with its whole-file digest while the archive is sent, and one that differs breaks the download off.
- Dragging items onto a folder moves them as [CatalogMutation](../catalog/CatalogMutation.md#catalog-mutation) describes; a move to another scope asks for confirmation. A folder in the list, in the tree and in the path takes them. Only a folder that can take them is marked, and a folded one in the tree unfolds when the pointer rests on it.
- The tree is one stop of the keyboard: up and down move, right unfolds, left folds or goes to the folder above, and Enter opens.
- A move through the dialog names its folder first: a click or an arrow key chooses, and one button that names the folder moves. The folder that already holds the items cannot be chosen for them.
- Enter or a double click opens a folder. On the desktop it opens a file as a read-only copy in the program that the system has for it; in a browser it shows the preview. Space shows the preview in both. Nothing that is changed in the copy comes back to the vault.
- The order can be chosen in the grid as in the list, and is kept.
- Letters typed in the list go to the next name that starts with them.
- Name collisions open the [CollisionDialog](./CollisionDialog.md#collision-dialog).
- Rename opens a dialog with the name; invalid and taken names explain the rule.
- On the desktop a download asks for a destination folder and never replaces a file there. In a browser it goes to the download list of the browser, as [DownloadContract](../transfer/DownloadContract.md#download-contract) describes.
- On the desktop the row and the tile of a file say the state of its latest transfer, with the reason when it is stalled. One that ended well or was canceled says nothing, and a later transfer of the same file replaces an earlier failure.
- Items with siblings of the same collision key show the similar names marker; conflict siblings show a conflict marker until they are renamed or deleted, with words for a screen reader, and the preview says what to do.
- The layout adapts down to a single column. Below 900 pixels, and on the desktop below 920, the preview is an overlay on the list. Below 760 pixels the sidebar opens from a button, and the new folder is in the menu of the upload. The list then leaves out the modified time first and the size next, so that a name always has at least 160 pixels.
- A file that is on its way into the open folder shows there below the folders, with its state and the reason when it stopped, and without evidence.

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
