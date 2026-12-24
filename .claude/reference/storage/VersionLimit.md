# Version Limit

## Description

The one rule of a vault for how many earlier versions of its files it keeps, and the care with which a cleanup applies it.

## Choices

```
all: Every version stays until the owner purges it. This is the default.
last: The newest N versions of each file. The current version is one of them, also when it is an older one that was made current again.
days: The current version, and each earlier one until N days after another version took its place. The days do not count from the day when it was written, so that a change of an old file never takes its only earlier state away at once.
```

## Stored As

- A small encrypted file in the hidden system folder of the [Vault](../catalog/Vault.md#vault). It uses the existing operations, so every reader that ever shipped accepts it and leaves it out of a restore. Each change of the rule is a new version of that file.
- The rule counts only when the device that made it the current one could manage the vault at that revision. Anything else in that place, and a rule that a client does not understand, means that all are kept.

## Confirmation

- A new rule purges nothing. The client shows which versions of which files would go and how much storage that is, and the owner confirms it. The confirmation names the rule that was shown. When another device changed the rule meanwhile, nothing goes and the client shows the new one.
- The confirmation and the first purge are one signed revision, or more when the purge does not fit in one.
- The daily cleanup of [GarbageCollection](./GarbageCollection.md#garbage-collection) says that a rule waits for its confirmation, and applies it from then on without a question.
- To keep all versions needs no confirmation.

## Applying

- An owner device that can manage the vault purges each [FileVersion](../catalog/FileVersion.md#file-version) that is beyond the rule. What a purge frees goes through the same deletion plan and grace as everything else.
- The current version never goes. A file without one keeps all that it has. Items in the trash and the system folder are left alone.
- A daily cleanup never relies on what another device signed alone. It counts only versions that this device saw at least a day ago as the newer ones.
- By the rule of the newest N, a daily cleanup takes a version only when this device itself saw longer ago than the trash period of [RetentionDefaults](./RetentionDefaults.md#retention-defaults) that another one had taken its place, and the signed time of that change is older than the period too. So a device that may only contribute cannot push out the good versions with a flood of new ones before the owner can see it. The time runs from the day when this device first saw the change, also after it was off for long.
- The preview says so in one sentence: each version stays at least 30 days after it was replaced. What the owner confirms after the preview goes at once.
- For the days of a version it counts the latest of the signed time, the last time when this device saw the vault before the change, and, when it never did, the first time when it saw the vault after it. A version whose replacement it did not see before this run stays.
- A person who confirms sees the dates and counts by them.
- The choice is made again on the present head before every signature, so that a version that another device just made current stays.
