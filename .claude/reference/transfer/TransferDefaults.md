# Transfer Defaults

## Description

The starting values of transfers. Each is a setting to benchmark, never an invariant; a change needs a recorded measurement.

## Level

starting default

## Segment Bytes

33554432

## Upload Workers Per Daemon

4

## Transfer Buffer Budget Mi BPer Daemon

256

## Paused Upload Grace Days

30

## Storage Grant Lifetime Minutes

15

## Reservation Lifetime Seconds

30

## Backoff Base Seconds

1

## Backoff Cap Seconds

300

## Integrity Retries Per Segment

2

## Preview Bandwidth Share Percent

20

## Service Transfer Budget Mi B

1024

## Concurrent Jobs

3

## Lowest Limit Bytes Per Second

32768

## Segment Seconds At Limit

20

## Author Defaults

The grant lifetime, reservation lifetime, backoff values, integrity retries, preview share, service budget, concurrent jobs, lowest limit and segment seconds at a limit are author defaults; the rest come from the architecture brief.

## Backoff

The backoff values are for the daemon and the native client. A page has shorter ones of its own.

## Illustrations

- A 32 MiB retry costs about 2.68 seconds at 100 Mbit/s before overhead.
- At 1 Gbit/s and 200 ms round-trip time, about 25 MB must be in flight to fill the path.
- These are calculations, not measurements. Goodput is measured as verified original bytes per elapsed second, including stalls.
