# Search View

## Description

Results of a local search, as [LocalSearch](../media/LocalSearch.md#local-search) describes, in the same grid and list as the browser.

## Entry

The search field has a query.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- Matches with their folder path, and the index coverage of the scope. The view says how many matches it has, and how many items of the scope are not indexed yet.

## Behaviour

- Results update as the user types, and older results stay visible, dimmed, until newer ones arrive.

## States

```
empty: No matches, with the coverage line when the index is incomplete.
partial: Coverage below complete, said with the count of unindexed items.
locked: Search is unavailable while locked.
```
