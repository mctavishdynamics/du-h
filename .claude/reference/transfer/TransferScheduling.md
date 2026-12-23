# Transfer Scheduling

## Description

How the daemon shares memory, disk, network and provider capacity between jobs so that large transfers move steadily and previews stay responsive.

## Rules

- Worker count and the transfer buffer budget start at [TransferDefaults](./TransferDefaults.md#transfer-defaults) and are bounded by memory, disk, network and provider response.
- Interactive work, such as previews, and bulk transfers have separate queues; interactive work keeps its share of bandwidth.
- Batches share bandwidth fairly. A job can be raised in priority.
- Several jobs move at once. A job with a higher priority goes before one with a lower priority, which goes on later from its confirmed segments.
- On 429, 503 or rising latency the daemon reduces concurrency, honours Retry-After, and waits with exponential backoff and full jitter. It grows concurrency slowly while throughput improves.
- Retries happen in one layer only, within a retry budget, so the daemon does not add load during an outage.
- Permission and disk-space errors block the job visibly instead of retrying.
- Integrity failures are retried at most the integrity retries of the defaults, each from another replica, then fail.
- The user can set a limit for sending and one for receiving, pause all transfers and change priorities. A limit holds for all jobs together and stays after a restart.
- A running transfer goes on with the renewed account session.
- The service judges the account session and the signature time of a request when the request arrives, so a slow line never makes it refuse a segment that was in time.
- The service has its own transfer budget, independent of clients.
