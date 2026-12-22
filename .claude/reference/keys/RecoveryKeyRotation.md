# Recovery Key Rotation

## Description

How the owner replaces the recovery recipient, tracks rewrap coverage by recovery epoch, and retires the old kit only after the new one verifiably restores everything retained.

## Steps

- The owner starts it explicitly on an owner device.
- The client generates a new recovery recipient of [KeyRoles](./KeyRoles.md#key-roles) and a new [RecoveryKit](./RecoveryKit.md#recovery-kit) for the next recovery epoch, and asks for its export and reopening as at creation.
- It signs a record that pins the new recipient for the new epoch. New versions and catalog keys are wrapped for it from that revision.
- It writes supplementary recovery envelopes, signed by the owner device, for every retained version key and catalog key, and tracks coverage as a count of covered and outstanding keys.
- It runs a complete verification with the new kit through the reader code, using only the new kit and archive access.
- Only then may the owner retire the old epoch, which removes the old recipient from future writes.

## Rules

- The settings view shows each recovery epoch, its creation date, its coverage and which kit opens which history.
- The client warns that old kits already copied keep opening the ciphertext they covered, and that historic ciphertext stays readable to them.
- Losing every applicable kit and every owner device is irreversible.
- A rotation that stops part-way keeps the old epoch active and resumes from its coverage count.
