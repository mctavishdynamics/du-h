# Transfer Scheduling

## Description

How the daemon shares memory, disk, network and provider capacity between jobs so that large transfers move steadily and previews stay responsive.

## Rules

- Worker count and the transfer buffer budget start at [TransferDefaults](./TransferDefaults.md#transfer-defaults) and are bounded by memory, disk, network and provider response.
- Interactive work, such as previews, and bulk transfers have separate queues; interactive work keeps its share of bandwidth and counts against the same limit.
- A job has one of three priorities: first, normal or last. There are no batches.
- Several jobs move at once, at most 3. A job with a higher priority goes before one with a lower priority, which goes on later from its confirmed segments.
- Jobs that wait for a segment slot get one in turn: a job never takes a free slot while another waiting job holds fewer.
- With a limit, at most as many segments move at once as the limit can carry in 20 seconds, and at least one, so that a pause loses little.
- On 429 or 503 the daemon halves the number of segments that move at once, honours Retry-After, and waits with exponential backoff and full jitter. It adds one again after a run of good answers. It does not measure latency.
- Retries happen in two layers. The transport repeats a safe request a bounded number of times. When that fails, the job waits for the network, and the daemon tries it again with a growing wait up to the backoff cap and no limit on the count.
- Permission and disk-space errors block the job visibly instead of retrying.
- Integrity failures are retried at most the integrity retries of the defaults, each from the next replica as [DownloadContract.failures](./DownloadContract.md#failures) states, then fail.
- The user can set a limit for sending and one for receiving, the number of segments that move at once, pause all transfers and change priorities. A limit is at least 32768 bytes per second. It holds for all jobs together, idle time earns no credit, so it holds after a pause too, and it stays after a restart.
- A running transfer goes on with the renewed account session.
- The service judges the account session and the signature time of a request when the request arrives, so a slow line never makes it refuse a segment that was in time.
- The service has its own transfer budget, independent of clients.
