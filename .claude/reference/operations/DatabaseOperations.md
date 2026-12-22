# Database Operations

## Description

How PostgreSQL, the live coordinator, is migrated, backed up and restored, and why its loss never touches content recovery.

## Role

PostgreSQL holds the opaque authorization index, quota ledger, transfer receipts, reservations, publication rows, export and maintenance jobs, and leases.

## Backups

- Base backups with continuous WAL archiving, encrypted, with keys kept apart from application secrets.
- An operational restore returns accounts, sessions history and jobs. Content recovery never needs it.

## Restore

- After a restore the service fences old workers and leases and reconciles authenticated heads from storage before it accepts writes or destructive maintenance, as [HistoryContinuation](../publication/HistoryContinuation.md#history-continuation) describes.

## Migrations

- Schema migrations run forward only, in a transaction where possible, and the service refuses to start on a schema it does not know.
