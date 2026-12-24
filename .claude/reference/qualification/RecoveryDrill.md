# Recovery Drill

## Description

The clean-machine restore that is the first demonstration of the product and the drill that owners can repeat.

## Demonstration

- Use two machines or isolated environments.
- Upload a multi-segment file, rename its parent folder, interrupt a replacement, complete it, then disconnect every application service.
- Give the second machine only the [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader), the [RecoveryKit](../keys/RecoveryKit.md#recovery-kit) and read access to the raw objects.
- It recovers both retained versions under the correct paths and verifies the exact bytes.
- Repeat with a damaged segment and an independent replica.

## Operator Loss

Remove the service, operator, PostgreSQL, identity provider, password, worker and every enrolled device. With independent read access, one kit and the reader, discover, authenticate, list, verify and restore every retained path and version. Any step that needs an endpoint, token, database dump or a fourth input is a defect.

## Owner Drill

- The desktop offers the drill to owners from settings, and `drive drill` does the same on the command line. The web has none, because a browser reaches the storage only through the service.
- The owner chooses a saved kit and one of the read paths of [DeploymentProfiles.independentAccessCheck](../deployment/DeploymentProfiles.md#independent-access-check). The recovery reader that is part of the daemon runs in a process of its own, which is told the kit and the read path alone. It knows no address of the service and no key of the device.
- It opens the vault with the kit and restores a sample of the current files into a temporary folder that only the user can read. The sample always holds the newest files, which an outdated kit does not open, and others from all over the vault that change from drill to drill. It has at most 6 files and 256 MiB, or the smallest file that was looked at when every one is larger.
- The daemon then compares the history of that storage and every restored byte with what this device verified. For this it needs the unlocked device, and not the service.
- The folder is removed at the end, on a stop, on a lock, and at the start of the daemon.
- The device keeps the time, the duration, the read path, the counts and the result of the last drill, sealed with its keys. It never keeps the kit or its passphrase. A drill that was stopped proves nothing and leaves the last result in place.
- A drill fails when the kit does not open the vault, when the storage holds another vault or another history, or when anything in the sample is missing, damaged or different. A failure names each reason, shows as a failure in the settings and in the status, and ends the command with an error status.
- A drill that passed says how many of how many files it restored and that the others were not read. When the storage is behind the vault, it names both revisions. Nothing calls it a full restore.

## Status

The automated drill runs the demonstration and the operator loss against a signature-checking S3 emulator with a primary and a replica bucket. It has not run on two machines or against the real provider.
