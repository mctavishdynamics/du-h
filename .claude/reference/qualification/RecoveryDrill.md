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

The desktop offers the same drill to owners from settings: it runs the reader against the independent read path with a kit the owner selects, restores a sample into a temporary folder, and records the time of the last drill.

## Status

The automated drill runs the demonstration and the operator loss against a signature-checking S3 emulator with a primary and a replica bucket. It has not run on two machines or against the real provider.
