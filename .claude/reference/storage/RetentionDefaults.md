# Retention Defaults

## Description

How long each kind of data is kept, defined separately for each kind.

## Level

starting default

## Trash Days

30

## Retained Versions

All versions are kept until the owner purges them or sets a limit for the vault, as [VersionLimit](./VersionLimit.md#version-limit) describes.

## Abandoned Staging Days

30

## Deletion Grace Days

7

## Backup Retention Days After Purge

30

## Provider Versions

Never relied on for recovery and never expired by blanket rules on live data.

## Author Defaults

Retained versions, the deletion grace and the backup retention after purge are author defaults; the trash period comes from the brief.
