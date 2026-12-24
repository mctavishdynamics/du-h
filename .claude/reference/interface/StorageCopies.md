# Storage Copies

## Description

The view of where the vault is stored, what the service keeps there and which deletion plans wait. An owner device cancels a deletion here, and plans one on the desktop.

## Entry

Opened from the sidebar.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- The standing of the copies in one sentence beside the mark of the backed-up flag, as [InteractionModel.standing](../design/InteractionModel.md#standing) describes: a target that misses data no copy has, then a target that cannot be reached, then a single copy, then a target that is still copying, and otherwise the number of places that hold the whole vault.
- Each storage target with its identifier, its role, the revisions behind it, its last error, the time it has been failing, and the result of its last check: objects intact, objects repaired, or objects that no copy has.
- The owner's own read paths of [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles), each with the time, the covered revision and the count of objects of its last check, a control that checks them now, and controls that add a read path and remove one.
- The deletion plans of [GarbageCollection](../storage/GarbageCollection.md#garbage-collection): the count of objects and the bytes of each, its state, the time it runs or the reason it waits, a halt of the vault with its reason, and a control that cancels a plan that is pending or stale.
- On an owner device on the desktop, the control that plans a cleanup. It expires the trash of the vault as [RetentionDefaults](../storage/RetentionDefaults.md#retention-defaults) says, and then signs the plan.

## Browser

- In a browser the view belongs to an owner device; other devices have no entry for it.
- It cancels a plan and plans none, and says that the desktop does. It shows no read paths, because a browser cannot reach storage without the service.

## States

```
loading: Nothing says that a copy is in order before the service answered.
empty: The service names no storage target; the view says so.
partial: The reason that the view could not be read shows in words.
offline: The copies and the plans that were read stay visible, and planning a cleanup is disabled. A check of a read path reads the storage without the service and stays possible.
denied: A device that is not an owner device sees the targets and no deletion plan.
failed: A failed check of a read path shows in the failure colour, with the name of the read path and its problem.
```
