# Lock And Unlock

## Description

How a device keeps its private keys protected, unlocks them, and what a lock removes. Signing in to the account is separate from unlocking and never unlocks.

## Native Device

- Private keys of [KeyRoles](./KeyRoles.md#key-roles) are kept in a file encrypted with a key derived from a local unlock passphrase. The passphrase always unlocks.
- The file that holds the keys and the second file of the platform keystore are readable by the user of the computer only, and the folders that hold them are closed to other users.
- The platform keystore can unlock instead of the person. On Linux this is the Secret Service of the desktop session. It holds a random key, and a second file holds the passphrase sealed for that key. Neither the files nor the keystore entry open the keys alone.
- The owner turns this on or off at any time while the device is unlocked. The setup in the window offers it, turned on, when the session has a keystore. A command line turns it on only when asked.
- The daemon proves that the keystore gives the key back before it relies on it. A keystore that is missing, locked or changed leaves the passphrase as the way to unlock.
- The daemon never makes the keystore ask the person anything unless the person just asked to unlock or to turn this on.
- The device stays locked after the lock command until the person unlocks it, also when the daemon starts again in the same session of the operating system.
- The default policy unlocks with the keystore when the operating system session starts and locks on the lock command, on sign-out of the operating system session and on removal of the device. Locking with the screen lock is an option, off by default.

## Browser Device

- A browser device keeps its private keys only wrapped by a key derived from a local unlock passphrase, in browser storage. Unlocking gives them only to the dedicated worker that runs the client core; the page never receives them. Locking ends that worker, and its memory with it.
- Beside the sealed state, the browser keeps the last verified head and the state of an unfinished upload, signed by the device and sealed for its unwrapping key. Nobody else can read or make them, so a service that shows an older history after a reload is a rollback. They stay readable when the access epoch rotates.
- The unlock passphrase never leaves the browser and is not the account password. A forgotten unlock passphrase means pairing that browser again. The page asks for the passphrase twice when it sets or changes it, and refuses a new one shorter than 10 characters.
- On a shared computer the owner can choose a session device, which keeps nothing after the tab closes and pairs again next time.
- Browser storage that the browser evicts loses the device. Nothing else is lost, because no browser holds the only copy of a key.

## Lock Effects

- Lock evicts decrypted keys, decoded previews, decrypted catalog pages and search indexes from memory, and deletes decrypted temporary files that the client created.
- Every transfer and job pauses in the locked transfer state and resumes after unlock. Nothing goes on while the device is locked.

## Distinctions

```
lock: Keys leave memory; the device stays enrolled and signed in.
signOut: The account session ends; keys stay protected on the device.
removeDevice: An owner device revokes the grant in the list of devices. The removed device then deletes its keys and caches as [Revocation](./Revocation.md#revocation) states.
forgetBrowser: A browser deletes its own keys, saved uploads and cached previews. Its grant stays until an owner device removes it, and the browser says so.
```
