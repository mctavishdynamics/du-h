# Search View

## Description

Results of a local search, as [LocalSearch](../media/LocalSearch.md#local-search) describes, in the same columns and tiles as the browser.

## Entry

The search field has a query.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- Matches with their folder path, and the index coverage of the scope.
- The field that holds the words, for a match in the content.
- For how many files of a covered kind the content is indexed, when that is not all of them, and whether the index is being built.
- How many items match when not all of them show.

## Recent

A view of its own lists the files whose current version is the newest, from any device, with folder, time and device.

## Behaviour

- The column headers sort the matches, too.
- Folders are among the matches. While results show, the path says what was searched, and behind an opened match it leads back to them. A button in the field ends the search, as Escape does.
- Inside a folder, a check box limits the matches to that folder and what lies below it.
- Results update as the user types, and older results stay visible, dimmed, until newer ones arrive.
- When there are more matches than the list holds, it says how many are listed and how many there are.

## States

```
empty: No matches, with the coverage line when the index is incomplete.
partial: Coverage below complete, said with the count of unindexed items.
locked: Search is unavailable while locked.
```
