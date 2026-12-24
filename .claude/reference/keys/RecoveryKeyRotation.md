# Recovery Key Rotation

## Description

How the owner replaces the recovery recipient, tracks rewrap coverage by recovery epoch, and retires the old kit only after the new one verifiably restores everything retained.

## Steps

- The owner starts it explicitly on an owner device.
- The client generates a new recovery recipient of [KeyRoles](./KeyRoles.md#key-roles) and a new [RecoveryKit](./RecoveryKit.md#recovery-kit) for the next recovery epoch, and asks for its export and reopening as at creation.
- It signs a record that pins the new recipient for the new epoch. New versions and catalog keys are wrapped for it from that revision.
- It writes supplementary recovery envelopes, signed by the owner device, for every retained version key and catalog key, and tracks coverage as a count of covered and outstanding keys.
- It runs a complete verification with the new kit through the reader code, using only the new kit and archive access.
- Only then may the owner retire the old epoch, which removes the old recipient from future writes. That starts a new access epoch, so that the old kit opens neither names nor content of what follows.

## Rules

- The settings view shows each recovery epoch, its creation date, its coverage and which kit opens which history.
- The client warns that old kits already copied keep opening the ciphertext they covered, and that historic ciphertext stays readable to them.
- Losing every applicable kit and every owner device is irreversible.
- It needs no old kit, so the owner of a vault whose kit was lost or never saved gets one this way.
- Until the saved new kit was reopened nothing in the vault changes, and the owner can give the change up.
- Coverage is counted from the archive, not from a note of the device, so another owner device can go on. It finishes with the new kit.
- Only an envelope that an owner device signed counts as covered. One that does not open the key it names is made again before the old epoch ends.
- When another owner device replaced the key meanwhile, the kit made here opens nothing. The app says so, asks to destroy it, and lets the owner start again.
- A rotation that stops part-way keeps the old epoch active and resumes from its coverage count.
