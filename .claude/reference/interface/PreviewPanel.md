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
- Size, modified time, current version and number of retained versions.

## Actions

- Play, play the original, download and open the version history. Rename, move, trash and the other actions are those of the selection in the [FileBrowser](./FileBrowser.md#file-browser). A browser also offers to read the file back and verify it.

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
