# Preview Panel

## Description

The upper half of the file browser: the preview or player of what is selected and, at its right, the details with evidence, versions and actions.

## Entry

An item is selected, or a folder is open.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- The large preview, or the player of [VideoPlayback](../media/VideoPlayback.md#video-playback) with quality and source or proxy shown.
- Below a video, the choice of quality of [VideoPlayback](../media/VideoPlayback.md#video-playback) with one line that says what plays. Where a server has the converter of [ServerConversion](../media/ServerConversion.md#server-conversion), it also reaches the qualities without a stored copy, after a question that says what the server can read and for how long.
- The full evidence strip under the name.
- Each evidence flag with its time, replica and covered revision.
- Size, modified time, current version and number of retained versions, and any transfer in progress with its reason.
- On the desktop, the number of versions on the button that opens their list, when there is more than one.
- The first MiB of a text file, as plain text and never as a page. It says when it shows only the beginning, and when a file with the name of a text is none.
- The pages of a PDF, drawn by a reader that comes with the client and opens the verified parts as it needs them. It runs no script of the document, follows no link and loads nothing from elsewhere. The desktop window has no such reader: it shows the first page as a preview, or says why there is none and what shows the file.
- The whole name, on as many lines as it needs, up to eight.

## Viewer

- Full screen, a click on the preview or Space shows it over the whole window, with download, Enlarge, the previous and the next file and Close. The arrow keys go to the previous and the next file; Escape and Back close it.
- It shows the large preview, never the original, and loads the neighbours ahead. A video that plays goes on there.
- While a video plays in the desktop window, Space pauses it, the left and right arrows go five seconds back and on, M mutes it, and Escape closes the view while the video goes on in the panel.

## Actions

- Download as the first one, then the version history of a file, rename, move, move to another vault where there is one, and trash, below the properties. Verify now stands beside the evidence.
- The open folder has its actions there too, however it was opened, but the vault itself has none.

## States

```
loading: The placeholder, then the preview.
empty: The vault or an empty folder is open; it says what it holds.
partial: Preview pending, shown as such, with the reason, such as waiting for a capable device.
locked: Closes on lock.
offline: Cached preview if present; playback of uncached parts disabled.
denied: Outside the grant.
failed: Preview failed, with no effect on the file's integrity, said so.
```
