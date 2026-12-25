# Interaction Model

## Description

The behaviour that both clients share: the deliberate restraint of the interface, evidence and transfer state as primary information, keyboard-first operation, the shared surface states and how security warnings look.

## Objective

The clients are a file manager and look like one: simple, calm and without surprises. The interface is deliberately clean and simple. This restraint is the chosen scope of the v1 phase of [Phases](../conventions/Conventions.md#phases), not a lasting style, and it never makes a screen less clear about whether files are safe.

## Scope

Simple means fewer decisions and less duplication on each screen. It does not mean fewer capabilities, fewer safety signals, roomier rows or fainter text. Every v1 capability stays reachable; what shrinks is what each screen shows and offers at first sight. Density is acceptable.

## Excludes

- Rows and tiles that carry the details of one item, which belong to the preview panel or the details of a job.
- Irregular alignment. Names, marks, sizes and times share their edges from row to row.
- States shown to the owner that the owner can neither act on nor learn from.
- Controls without a v1 task.
- Decoration, such as titles repeated as subtitles, descriptions that repeat their label, cards nested in cards, a tab bar with one tab, filler text and padding beyond the spacing of [Theme](./Theme.md#theme).
- Removing or hiding a safety signal in the name of simplicity.

## Restraint

- What a single owner does often in v1 stays on the first view of a surface. The choice follows how often the task occurs, not taste.
- What leaves the first view is reached through one visible, labelled control, and lies at most one level below it. There is no third level, and no path that only hover or a shortcut reaches.
- A list row holds one line, and a tile its thumbnail, its name and its marks: what identifies the item, the compact evidence strip and the few facts that its surface names. The details of one item, such as evidence times, versions and full errors, live in the PreviewPanel or the details of a job, and the row does not repeat them. The short reason of a stalled or failed state is the exception and stays in the row. A transfer that is not finished takes a second line for its state, whose reason is never cut; a finished one goes back to one line.
- Problems always stay on the first view: security warnings, stalled and failed reasons, failed checks, conflict and similar names markers, and the shared surface states. Each shows its cause and the action that resolves it. No problem sits behind a disclosure, and no warning appears without its cause and its action.
- An element that the restraint keeps out of v1 altogether stays in the specification with a later or deferred phase of [Phases](../conventions/Conventions.md#phases), so that a v1 review ignores it and that phase can restore it. An element that only leaves the first view stays in v1 at the second level.

## Evidence Strip

- Every file in the open folder, every tile and the details show an evidence strip: six small marks in the order of [EvidenceStatus](../evidence/EvidenceStatus.md#evidence-status) flags, each filled, hollow, pending or failed, each with its own shape.
- The details of the selected file show the full strip, larger, with each flag in words.
- Rows and tiles show the compact strip. It keeps the six marks in the same order and shapes in the quiet text colour, with only pending marks in the pending colour and failed or cleared marks in the failure colour. A healthy row is quiet, and the worst state of the item is visible at a glance. In the columns before the open folder a file shows a mark only for a problem.
- The accessible name of a row starts with its worst evidence state, and screen readers read the flags as text.
- A mark never shows a success that is stale. Offline, the strip shows as cached with the time of the last refresh. A flag that waits, as in a paused transfer or a paused check, shows pending. A failed check shows the mark failed until a later check passes.
- Hovering or focusing a mark shows its time, replica and covered revision. The PreviewPanel names each flag in words with what was checked and when, so no label exists only in a tooltip.
- The row of an upload in the transfers shows the compact strip once its record is being saved. Until the history lists the version, stored and catalog committed are pending there and nothing else is set. Then it is the strip of that version, as the row of its file shows it. A version that was purged since, a failed or canceled upload and a download show no strip.
- Nothing combines them into one success mark.

## Transfer State

A file with an active or stalled transfer shows its state of [TransferStates](../transfer/TransferStates.md#transfer-states) and, when stalled, its reason in the row itself, not only in the transfer panel.

## Changes

- A new folder, a rename, a move and a move to trash show at once, while the signed change is saved behind them. Until it is saved the item shows as being saved, and nothing says that it is committed.
- What the device can check by itself, such as a taken name, is checked before it is saved, and said where it was typed.
- A change that fails is taken back in view, with the reason. A window does not close silently while a change is being saved.
- A change that succeeded shows a short message. Where the change can be taken back, the message carries Undo, as a move to trash can.
- Control or Command Z takes back renames, moves and moves to trash one after the other, from the last one to the first since the vault was opened. A step that cannot be taken back any more, because the item changed since or was deleted for good, says so and is left out.
- Nothing replaces an item in silence. A taken name is refused while it is typed in, with the reason beside the field.
- A list keeps its rows while it is read again.

## Context Menu

The secondary mouse button opens the actions of the item under the pointer, or of the selection when the item is part of it. The menu takes the keyboard, keeps the items that it was opened for, and closes on any other action. The same actions stand in the details panel, so nothing is only in the context menu.

## Touch

- In a browser, on a narrow window or a coarse pointer, every control is at least 44 pixels high. The desktop window keeps its row heights.
- One tap opens an item. Each row has a visible control for its actions, because a finger has no secondary button and no hover.
- A Select button starts a selection. Then a tap adds or removes an item, a lamp before each shows whether it is selected, and a bar shows the count, the actions and Done. Back ends it.

## Standing

- A surface about safety opens with the one fact that it is about, such as whether the recovery kit was tested or how many places hold the vault. The fact is a short sentence beside the mark of its flag, in the title size, with what it rests on below and the action that improves it at its side.
- A fact that needs the owner has the pending or the failure colour, and its action is the primary one of the surface. A fact in order stays quiet. It states one flag only and never sums up several.

## Action Weight

- A surface has at most one primary action in view. Something done once in a while is a button that opens its fields, never fields that always stand open.
- What is under way disables only the control that started it.
- An error shows beside the field or the button that caused it, never only in a message that goes away.
- A message about an error stays until it is closed. Others go by themselves, and wait while the pointer or the focus is on them. Up to three show at once, so that each keeps its Undo.

## Navigation

- In a browser, Back and Forward move between the surfaces and folders that were open, and close a preview that covers the list. Leaving the page locks the vault, so Back never leaves it by surprise. The address and the title of the page name nothing of the vault.
- Every surface has one left edge, which its title, its headings and its rows share.

## Surface States

```
truth: A surface never says that something is empty, absent or in order before it has read it. Until then it shows as loading, and when the reading failed, as failed.
loading: Skeleton rows in the layout of the content, never a blank view.
empty: One sentence saying why it is empty and the action that fills it.
partial: The loaded part, with a line saying what is missing and why.
locked: The structure stays hidden; one unlock action in the centre.
offline: Cached content stays visible and marked as cached, with the time of the last refresh; actions that need the service are disabled with the reason.
denied: Says which grant is missing and which owner device can give it.
failed: The error in plain words, its code in the details, and a retry where retrying helps.
```

## Security Warnings

- History rollback, forks, failed pairings and lasting failures to verify use the security warning colour, a banner that stays until resolved, and a details view with revision numbers and times.
- They never auto-dismiss and are never shown as a network problem.

## Keyboard

- Every action is reachable by keyboard. Arrow keys move the focus, Shift extends a selection, Control or Command toggles an item, Enter opens, Space shows the preview over the whole window, F2 renames, Delete moves to trash, slash and Control or Command F search, and Escape closes the innermost panel or dialog. In the columns right goes into a folder and left to the one above. On a button the keys belong to the button. Home and End move to the first and last item of a list, PageUp and PageDown move by a page, Control or Command A selects every item, and Backspace moves to the folder above.
- Enter in a field of a dialog goes to the next field that still needs something, and in the last one presses the main button. A dialog that deletes or removes waits for its button.
- The desktop also closes with Control Q or W, locks with Control L, reads again with F5, makes a folder with Control Shift N, uploads with Control U and lists every key with Control Slash. A menu shows the key of each action beside it.
- Text fields move and delete by word and by line as the platform does. A hidden field has no words, so that its dots reveal none.
- Focus is visible, follows a logical order, and returns to the control that opened a dialog when it closes. A new reading of the list does not take it away. After a deletion it is on the next item.

## Accessibility

Both clients expose roles, names and states to assistive technology, support text scaling to 200 percent without loss of function, and announce transfer completion and failures politely.

## Wording

Plain and exact. Times are absolute with relative hints, sizes use binary units for files, and evidence uses the flag names.
