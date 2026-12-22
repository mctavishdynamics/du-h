# Route Evaluation

## Description

The open question of the fastest route from Thailand, where the owner works, to storage in Europe, and how it is decided.

## Level

open qualification

## Candidates

- The current route.
- A relay colocated with the European primary bucket.
- A nearby Singapore S3 endpoint as a separate test target.
- A regional relay with a measured second leg, if the nearby route consistently wins.

## Rules

- Time to regional acceptance and time to final storage are separate metrics.
- Custom UDP, QUIC or channel bonding are not added before the bottleneck is measured.
- MASV on the same connection may serve as a separate user-experience reference.
