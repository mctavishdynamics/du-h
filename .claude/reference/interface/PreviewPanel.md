# Preview Panel

## Description

The side panel that shows one selected item: its preview or player, its evidence in full, its versions and its actions.

## Entry

One item is selected and the panel is open.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- The large preview, or the player of [VideoPlayback](../media/VideoPlayback.md#video-playback) with quality and source or proxy shown.
- The full evidence strip in its header, beside the name.
- Each evidence flag with its time, replica and covered revision.
- Size, modified time, current version and number of retained versions, and any transfer in progress with its reason.
- On the desktop, the number of versions on the button that opens their list, when there is more than one.
- The first MiB of a text file, as plain text and never as a page. It says when it shows only the beginning, and when a file with the name of a text is none.
- The pages of a PDF, drawn by a reader that comes with the client and opens the verified parts as it needs them. It runs no script of the document, follows no link and loads nothing from elsewhere. The desktop window has no such reader: it shows the first page as a preview, or says why there is none and what shows the file.
- The whole name, on as many lines as it needs, up to eight.

## Viewer

- A click on the picture, or Space while the panel is open, shows it over the whole window. The arrow keys and two buttons go to the previous and the next picture of the list; Escape and Back close it.
- It shows the large preview, never the original, and loads the neighbours ahead.

## Actions

- Download, open version history, rename, move, trash and verify now.

## States

```
loading: The placeholder, then the preview.
empty: Nothing selected; the panel says to select an item.
partial: Preview pending, shown as such, with the reason, such as waiting for a capable device.
locked: Closes on lock.
offline: Cached preview if present; playback of uncached parts disabled.
denied: Outside the grant.
failed: Preview failed, with no effect on the file's integrity, said so.
```
