# Hetzner Limits

## Description

The published limits of Hetzner Object Storage that shape placement, object sizes and request rates, as recorded in the architecture brief of 21 December 2026. They are rechecked at each deployment.

## Level

measured evidence

## Per Bucket

```
maximumTerabytes: 100
maximumObjects: 50000000
requestsPerSecond: 750
```

## Per Source Address

```
requestsPerSecond: 750
parallelTcpSessions: 256
```

## Minimum Billable Kilobytes

64

## Unsupported

- Conditional PUT and DELETE on versioned buckets.
- Built-in replication.
- Bucket notifications.

## Consequences

- At 32 MiB per segment, 1 TiB of payload needs 32768 objects, and 100 decimal TB of large media about 2.98 million objects before overhead.
- A million separate tiny thumbnail objects would bill at least 64 GB, so small derivatives are cached and packed when measurements justify it.
- v1 stores one object per small original, including empty files, and batches recovery records.
- Traffic inside the eu-central network zone is free under the published terms; actual routing is verified.

## Sources

- Hetzner Object Storage overview, supported actions and general FAQ, docs.hetzner.com, read for the brief of 21 December 2026.
