# Benchmark Protocol

## Description

How transfer settings are compared, so that a change of a starting default in [TransferDefaults](../transfer/TransferDefaults.md#transfer-defaults) rests on a repeatable measurement.

## Protocol

- Start with a 10 GiB incompressible fixture.
- Compare the same routes in both directions at matched times, with concurrency 1, 4 and 8 and two segment sizes, then refine only the winners.
- Run shortlisted configurations at least three times, separately at peak and off-peak times.
- Record verified throughput, retries, retransmitted bytes, p95 latency, CPU, resident memory, disk and egress, with the workload, platform, route, provider and software versions.

## Rules

- A setting changes only with a recorded result; a single run never becomes an invariant.
