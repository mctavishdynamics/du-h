# Transfer Scheduling

## Description

How the daemon shares memory, disk, network and provider capacity between jobs so that large transfers move steadily and previews stay responsive.

## Rules

- Worker count and the transfer buffer budget start at [TransferDefaults](./TransferDefaults.md#transfer-defaults) and are bounded by memory, disk, network and provider response.
- Interactive work, such as previews, and bulk transfers have separate queues; interactive work keeps its share of bandwidth and counts against the same limit.
- Batches share bandwidth fairly. A job can be raised in priority.
- Several jobs move at once, at most 3. A job with a higher priority goes before one with a lower priority, which goes on later from its confirmed segments.
- Jobs that wait for a segment slot get one in turn: a job never takes a free slot while another waiting job holds fewer.
- With a limit, at most as many segments move at once as the limit can carry in 20 seconds, and at least one, so that a pause loses little.
- On 429, 503 or rising latency the daemon reduces concurrency, honours Retry-After, and waits with exponential backoff and full jitter. It grows concurrency slowly while throughput improves.
- Retries happen in one layer only, within a retry budget, so the daemon does not add load during an outage.
- Permission and disk-space errors block the job visibly instead of retrying.
- Integrity failures are retried at most the integrity retries of the defaults, each from another replica, then fail.
- The user can set a limit for sending and one for receiving, the number of segments that move at once, pause all transfers and change priorities. A limit is at least 32768 bytes per second. It holds for all jobs together, idle time earns no credit, so it holds after a pause too, and it stays after a restart.
- A running transfer goes on with the renewed account session.
- The service judges the account session and the signature time of a request when the request arrives, so a slow line never makes it refuse a segment that was in time.
- The service has its own transfer budget, independent of clients.
