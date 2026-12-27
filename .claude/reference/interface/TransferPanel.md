# Transfer Panel

## Description

The view of every upload and download, with what is moving, what is stalled and exactly why.

## Entry

Opened from the bar at the foot, which says from the start of a transfer what moves and how far it is.

## Rules

- A paused or canceled job gives its place to the next one at once.
- A job that failed, or whose source changed, starts again as a new job.
- On the desktop a download that is blocked by a full disk, a taken name or a denied permission can go into another folder, and a job that waits for the network can be tried at once.
- On the desktop a paused upload says by when it must resume before it starts over, and a job with an incident says what happened, where the daemon reports them.
- Locking or signing out by hand while a job is not finished asks first, with going on as the suggestion, and names the first of those jobs.
- Files that need more than the free space of the vault are refused before anything is sent, with both figures.
- An upload whose folder was deleted meanwhile keeps what was sent and offers another folder.
- An upload that went beside the file of another device, as a conflict of [CatalogMutation](../catalog/CatalogMutation.md#catalog-mutation), says so with the name that it has there, in its row and in a message at its end.
- An interrupted upload whose note the browser cannot read is listed without a name, with the advice to upload its file again.

## Shows

- Batches with their jobs. A batch line shows its total progress and speed. Each job row shows name, direction, state of [TransferStates](../transfer/TransferStates.md#transfer-states) with its reason, confirmed bytes of total, estimated time, and the evidence strip once publishing starts.
- Details of a job, opened from its row: speed, retries when there were any, the route when there is more than one, verified bytes, retry traffic separate from progress, pause reason, what a restart will do, pending catalog and replica status, and the full error.
- Jobs in three groups, each only when it has jobs: those that need the owner, those in progress, and those that ended. Only a job that has not ended shows a progress bar, so that the accent marks what moves. While the pointer is over the groups, a job that ends stays in its place, and goes to its group once the pointer has left. On the desktop it keeps the height of its row too, and a new job follows the last one.
- Global controls: pause all, bandwidth limit, clear what ended. A failure stays until the owner dismisses it.
- The local folder of a finished download, with a way to show the file there. When the last download ends, a message says where the files are, with the same way.
- Each [RemoteDownload](../transfer/RemoteDownload.md#remote-download) of the vault, also one that another device began, with its website and what it waits for, and with ways to cancel it, try it again and dismiss it.

## Actions

- The actions that the state of each [TransferJob](../transfer/TransferJob.md#transfer-job) allows, and change priority by keyboard or drag.

## States

```
empty: No transfers, with the hint to drop files anywhere.
offline: Jobs show waiting for network.
locked: Jobs that need keys show locked.
failed: The daemon is unreachable; the desktop GUI says so and offers to start it.
```
