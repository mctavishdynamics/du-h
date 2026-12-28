# File Browser

## Description

The main view: the folders and files of a vault in columns, with a large preview and the details of what is selected above them.

## Entry

An unlocked vault is open.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Layout

### Frame

- A bar at the top with the path, then search, new folder and upload. A bar at the foot with the places as tabs at its left, and transfers, used space, settings and lock at its right.
- Between them two halves. The upper one holds the preview and, at its right, the details. The lower one is always columns. A divider between them moves by pointer and arrow keys, and the client remembers it. In a low window both halves keep a useful height.
- The tabs are Files, Recent, Shared and Trash. Resting on a tab that is not open shows a small look into it above the tab, with its first four items, which can be opened from there.
- What needs the owner and has no other place stands before the transfers, with a lamp and as a button that leads to it, such as a recovery kit that was not tested, a second device that is missing or space that runs out. The most urgent one shows, and the others are in its menu.
- Transfers say what moves and how far it is, or how many need the owner. The used space leads to the storage and its copies.
- While a [VerificationRun](../evidence/VerificationRun.md#verification-run) goes on, a line under the bar at the top names the file it reads and how many files it has checked of all, and has Stop. It stays while the person opens other folders, and when the window opens on a run that is already going.

### Path

- The path always shows the vault and the open folder; what is between them folds into a menu when it is long. The open folder has its whole name.
- Back and Forward lead through folders, searches and surfaces to the row that was selected: the buttons of the browser, on the desktop two buttons before the path, Alt with an arrow key and the side buttons of the mouse. A lock clears the way.

### Columns

- One column for each folder from the vault to the open one. The last one is the open folder and takes the width that is left. They scroll sideways to the last one when they do not fit.
- A click on a folder opens its column. A click on a file selects it and shows it above.
- A row of the open folder shows icon, name, transfer state, evidence strip and size. Its heading sorts by name, size and modified time, up or down, and shows the modified time when the column is wide enough. The columns before it show icon and name. Folders come first. The client remembers the order, and while the vault is open the scroll position and the focused item of each folder.
- Recent and search results have one column, with the folder and the time of each file.

### Preview

- With one file selected, its large preview, with Enlarge, the previous and the next file, and Full screen. Enlarge always shows it larger and shows only where there is a preview. Full screen covers the whole window; its Close is at the right end, as Full screen is.
- With a folder open, with several items selected or with search results, their thumbnails as tiles or as a list. The choice between both is in the heading of this half and only there while it lists items.
- A tile has a thumbnail, the name and the evidence strip, and in Recent and in search results the folder and the time. A click opens it. For everything else it is the same item as its row: menu, Control and Shift selection, dragging and dropping. While some tiles are selected all stay in place.

### Details

The [PreviewPanel](./PreviewPanel.md#preview-panel): what is selected, its properties, and its actions below them. When the panel is too low for both, the actions stay in sight and the properties scroll.

### Names

A long name is cut in its middle, so that its end and its extension show; its whole text is in a tooltip and in the details.

### Widths

Widths and heights follow the text size. When a name would have less than 12 times the text size, the modified time leaves the column.

### Narrow

- Below 760 pixels there is one column. It lists the open folder, as rows or tiles, and a selected file covers it with its preview, actions and details, and a way back.
- The heading of the folder has Select, a menu with the actions of the folder and the choice of rows or tiles. While the vault is open, that menu holds Verify all unverified.
- The tabs stand at the foot with an icon each, and a fifth one, More, holds transfers, settings, what needs the owner and lock.
- Transfers that move have a line above the tabs. It covers nothing.

## Behaviour

- A folder of the vault is read whole from the verified catalog. Only the visible window plus a modest overscan of rows is drawn and decoded; a 5000-photo folder scrolls without reading originals, through [ImagePreviews](../media/ImagePreviews.md#image-previews).
- Dropping files or folders from the system starts an upload with preflight that lists unsupported names, inaccessible entries, links, quota, duplicate selections and collisions before anything is sent; relative paths and empty folders are kept. The files go to the folder that was open, or under the pointer, when they were dropped. While a file is dragged, a hint that stays in view names that folder, and a folder row under the pointer is marked. Until the first file is queued, a tray says what is being prepared, with a way to stop.
- While search results show, nothing can be added, and the results say that they are not one folder.
- An action reaches only selected items that are in view. Another query or folder clears the selection.
- The menu key and Shift+F10 open the menu of the row that the keyboard is on.
- The folders of a drop are made in one signed revision.
- Where the server has a fetcher, From a link beside the upload asks for the link of a [RemoteDownload](../transfer/RemoteDownload.md#remote-download) into the open folder. It shows the name and the size that the server found before anything starts, and offers to unzip a ZIP file. A ZIP file in the vault has Unzip among its actions there, for a person who may add files.
- A file on its way shows in its folder from the start, dimmed, with its state or reason and how much has arrived. It cannot be selected.
- No row moves away under the pointer because an upload ends. While the pointer is over the list, a file that arrived takes the place that got free among the files on their way, or follows the last row. When the pointer has left, all are in their order. A finger counts as the pointer while it touches the list and a moment longer.
- A folder, or more than one item, downloads as one ZIP file without compression, with its empty folders and times. Every file is compared with its whole-file digest while the archive is sent, and one that differs breaks the download off.
- Dragging items onto a folder moves them as [CatalogMutation](../catalog/CatalogMutation.md#catalog-mutation) describes; a move to another scope asks for confirmation. A folder in a column, a tile and the path take them. Only a folder that can take them is marked, and one opens when the pointer rests on it.
- Move to opens a dialog with the folders of the vault in columns, as the view has them, at the folder that holds the items, which is marked and cannot be chosen for them. A folder cannot go into itself. The path above the columns leads back up to the vault. The arrow keys go through the columns, and Enter or one button moves.
- The columns are one stop of the keyboard, and so are the tiles.
- Enter or a double click opens a folder. On the desktop it opens a file as a read-only copy in the program that the system has for it; in a browser it shows the preview over the whole window. Space does that in both. Nothing that is changed in the copy comes back to the vault.
- Tiles have the order of the column below them.
- Letters typed in the list go to the next name that starts with them.
- Name collisions open the [CollisionDialog](./CollisionDialog.md#collision-dialog).
- Rename and New folder take the name in the row, and on a narrow window in the heading of the open file or folder. Enter keeps it, Escape leaves everything as it was, and a new folder is made only with its name. Invalid and taken names explain the rule beside the field. A name typed without its extension keeps the extension.
- On the desktop a download asks for a destination folder and never replaces a file there. In a browser it goes to the download list of the browser, as [DownloadContract](../transfer/DownloadContract.md#download-contract) describes.
- On the desktop the row and the tile of a file say the state of its latest transfer, with the reason when it is stalled. One that ended well or was canceled says nothing, and a later transfer of the same file replaces an earlier failure.
- Items with siblings of the same collision key show the similar names marker; conflict siblings show a conflict marker until they are renamed or deleted, with words for a screen reader, and the preview says what to do.
- A file that is on its way into the open folder shows there below the folders, with its state and the reason when it stopped, and without evidence.
- The vault has one action, Verify all unverified, in its details and, on a narrow window, in the menu of its heading. It starts a [VerificationRun](../evidence/VerificationRun.md#verification-run) over the whole vault, whatever folder is open, and reads no version that has a kept check outcome again. It is not offered while the vault is offline or a run goes on.
- At the end of a run a message says how many files it checked. When one or more files did not verify, the message names each of them with its reason and stays until it is closed, and each of those files shows its verified mark failed. A stopped run says how many files it checked and how many are left.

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
