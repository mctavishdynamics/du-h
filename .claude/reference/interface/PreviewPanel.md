# Preview Panel

## Description

The upper half of the file browser: the preview or player of what is selected and, at its right, the details with evidence, versions and actions.

## Entry

An item is selected, or a folder is open.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- The large preview, or for a video the player of [VideoPlayback](../media/VideoPlayback.md#video-playback) with its deck, also before it plays: the time as a row of pictures, the controls, the choice of quality and one line that says what plays. There is no button that ends the player: pause and another file do that.
- For an audio file the same player without pictures. Its choice is the original or the smaller form that a server makes.
- In the choice of quality every quality is always there. Where a server has the converter of [ServerConversion](../media/ServerConversion.md#server-conversion), it also reaches the qualities without a stored copy, after a question that says what the server can read and for how long.
- The full evidence strip under the name.
- Each evidence flag with its time, replica and covered revision.
- Size, modified time, current version and number of retained versions, and any transfer in progress with its reason.
- On the desktop, the number of versions on the button that opens their list, when there is more than one.
- The first MiB of a text file, as plain text and never as a page. It says when it shows only the beginning, and when a file with the name of a text is none.
- The pages of a PDF, drawn by a reader that comes with the client and opens the verified parts as it needs them. It runs no script of the document, follows no link and loads nothing from elsewhere. The desktop window has no such reader: it shows the first page as a preview, or says why there is none and what shows the file.
- The whole name, on as many lines as it needs, up to eight.

## Viewer

- Full screen, a click on the preview or Space shows it over the whole window, with download, Enlarge, the previous and the next file and Close. The arrow keys go to the previous and the next file; Escape and Back close it. A press on a video plays it, and the key in its deck shows it over the whole screen.
- It shows the large preview, never the original, and loads the neighbours ahead. A video that plays goes on there.
- With a video, Space plays and pauses it and F is the key for the whole screen. While it plays, the left and right arrows go five seconds back and on and M mutes it. In the desktop window, Escape closes the view while the video goes on in the panel.

## Actions

- Download as the first one, then the version history of a file, rename, move, move to another vault where there is one, and trash, below the properties. Verify now stands beside the evidence.
- The open folder has its actions there too, however it was opened. When the vault is open, its one action is Verify all unverified.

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
