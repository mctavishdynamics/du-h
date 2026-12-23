# Lock And Unlock

## Description

How a device keeps its private keys protected, unlocks them, and what a lock removes. Signing in to the account is separate from unlocking and never unlocks.

## Native Device

- Private keys of [KeyRoles](./KeyRoles.md#key-roles) are kept in the platform keystore. On Linux this is the Secret Service of the desktop session; without one, the keys are kept in a file encrypted with a key derived from a local unlock passphrase.
- The default policy unlocks with the keystore when the operating system session starts and locks on the lock command, on sign-out of the operating system session and on removal of the device. Locking with the screen lock is an option, off by default.

## Browser Device

- A browser device keeps its private keys only wrapped by a key derived from a local unlock passphrase, in browser storage. Unlocking gives them only to the dedicated worker that runs the client core; the page never receives them. Locking ends that worker, and its memory with it.
- Beside the sealed state, the browser keeps the last verified head, encrypted for the device, so that a service that shows an older history after a reload is a rollback.
- The unlock passphrase never leaves the browser and is not the account password. A forgotten unlock passphrase means pairing that browser again.
- On a shared computer the owner can choose a session device, which keeps nothing after the tab closes and pairs again next time.
- Browser storage that the browser evicts loses the device. Nothing else is lost, because no browser holds the only copy of a key.

## Lock Effects

- Lock evicts decrypted keys, decoded previews, decrypted catalog pages and search indexes from memory, and deletes decrypted temporary files that the client created.
- Work that needs plaintext or keys pauses in the locked transfer state and resumes after unlock. Ciphertext-only work, such as receipt queries, continues.
- With background transfers enabled explicitly, the desktop daemon keeps a limited unlock: the version keys and source access of transfers already queued. It cannot browse, decrypt names for display, sign grants or start new transfers while locked.

## Distinctions

```
lock: Keys leave memory; the device stays enrolled and signed in.
signOut: The account session ends; keys stay protected on the device.
removeDevice: The owner revokes the grant and the device deletes its keys and caches.
```
