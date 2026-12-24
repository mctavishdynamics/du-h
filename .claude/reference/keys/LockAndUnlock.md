# Lock And Unlock

## Description

How a device keeps its private keys protected, unlocks them, and what a lock removes. Signing in to the account is separate from unlocking and never unlocks.

## Native Device

- Private keys of [KeyRoles](./KeyRoles.md#key-roles) are kept in a file sealed for a random key, and that key is sealed in the same file with a key derived from a local unlock passphrase. The slow derivation runs only at the creation, at an unlock and at a change of the passphrase. The passphrase always unlocks.
- The owner can change the unlock passphrase after typing the present one. The change makes a new random key, so that an older copy of the file with the former passphrase does not open the new one.
- Nobody can replace a forgotten unlock passphrase. The locked window says so, names the two ways on, another device or the recovery kit, and offers to set the vault aside and join again, with nothing deleted.
- A passphrase shows while it is typed only after the person asked for it, until the field is left or used. A field for one says when Caps Lock is on.
- The file is written only when something in it changed. Reading the vault or asking for the status never writes it.
- Beside it the device keeps the part of the vault that it verified, sealed with a key that comes from its own signing key, as HistoryVerification states. It holds names, and no content and no keys. Nobody opens it without the device keys, and without it only the next unlock takes longer.
- The files that hold the keys are readable by the user of the computer only, and the folders that hold them are closed to other users.
- The platform keystore can unlock instead of the person. On Linux this is the Secret Service of the desktop session, on macOS the Keychain and on Windows the Credential Manager. It holds a random key, and a second file holds the key of the first file sealed for that key. Neither the files nor the keystore entry open the keys alone, and the passphrase itself is kept nowhere.
- The owner turns this on or off at any time while the device is unlocked. The setup in the window offers it, turned on, when the session has a keystore. A command line turns it on only when asked.
- The daemon proves that the keystore gives the key back before it relies on it. A keystore that is missing, locked or changed leaves the passphrase as the way to unlock.
- The daemon never makes the keystore ask the person anything unless the person just asked to unlock or to turn this on.
- The device stays locked after the lock command until the person unlocks it, also when the daemon starts again in the same session of the operating system.
- The default policy unlocks with the keystore when the operating system session starts and locks on the lock command, on sign-out of the operating system session and on removal of the device. Locking with the screen lock is an option, off by default, as `screenLock` describes.

## Screen Lock

- The owner turns it on or off in the settings of the desktop or with `drive screen-lock`. It is about this computer and stays when a vault is set aside.
- On Linux the vault then locks when the login manager asks the session of the user to lock, when it says that the session is locked, and when the screen saver of the session becomes active. Each of them is enough alone. The sessions of other people count for nothing.
- On macOS and Windows the vault locks when the system says that the screen of this session is locked.
- It is a lock like every other one, with its [LockAndUnlock.lockEffects](./LockAndUnlock.md#lock-effects). Nothing asks first, because nobody is there to answer.
- It cannot be turned on in a session that does not tell of its screen. When a session stops telling, the settings and the status say that the option does nothing now.
- While the screen is locked, the keystore of the platform never unlocks the vault, neither by itself, nor on request, nor in a daemon that starts again. A person who types the passphrase, as from another computer, unlocks it.
- When the screen opens, the keystore unlocks what the screen locked, where the owner lets it unlock at all. Otherwise the vault waits for the passphrase.
- A lock by hand stays, whether it came before the screen lock or during it.
- A request to lock that no screen lock confirms ends only with the request to unlock, with a screen lock that is seen to open later, or with the person.

## Browser Device

- A browser device keeps its private keys only wrapped by a key derived from a local unlock passphrase, in browser storage. Unlocking gives them only to the dedicated worker that runs the client core; the page never receives them. Locking ends that worker, and its memory with it.
- Beside the sealed state, the browser keeps the last verified head, encrypted for the device, so that a service that shows an older history after a reload is a rollback. The same record holds the keys that the device received since the state was sealed.
- The state of an unfinished upload is kept in the same way. Both stay readable when the access epoch rotates.
- Beside both, the browser keeps the part of the vault that it verified, as a native device does, and never a later state than the head that it kept. Of several tabs one writes it at a time, and a tab that finds what it did not write begins it anew, or leaves it when the other one knows as much. A lack of space only makes the next unlock slower. It is deleted at sign-out, when the device is removed here, and when the service no longer knows the device.
- A page says that a change is saved, or an upload complete, only after the browser kept the head that holds it. Of two tabs, the one with the older head never replaces the later one. When the browser cannot keep it, the page says so.
- While a page holds the only copy of keys, such as those of a vault that is being made or of a device that was approved a moment ago, closing its tab asks first.
- The unlock passphrase never leaves the browser and is not the account password. A forgotten unlock passphrase means pairing that browser again. The page asks for the passphrase twice when it sets or changes it, and refuses a new one shorter than 10 characters.
- On a shared computer the owner can choose a session device, which keeps nothing after the tab closes and pairs again next time. It has no passphrase and writes neither keys, notes of uploads nor previews to browser storage. Its name says that it is temporary, it never becomes an owner device, and closing the vault also signs out.
- Changing the unlock passphrase asks for the present one first.
- Removing the device from a browser deletes its keys there. A device cannot revoke itself, so the page names the device to remove on an owner device, before and after.
- Browser storage that the browser evicts loses the device. When it was the only owner device, the administration of the vault is lost with it. So every client shows a lasting notice while a vault has one owner device, a stronger one when that is a browser, which leads to the pairing of a second.
- A browser locks by itself after a time without input: 15 minutes, 1 hour, 8 hours or never, chosen for that browser, 1 hour at first. It waits for transfers that run and locks when they end.
- When the account session ends, the vault stays open. The person signs in again in a new tab, and the open page goes on with its transfers.

## Lock Effects

- Lock and status answer at once, also while the service is away or slow. A request that runs at that moment ends, and what it still brings is dropped.
- Lock evicts decrypted keys, decoded previews, decrypted catalog pages and search indexes from memory, and deletes decrypted temporary files that the client created.
- Every transfer and job pauses in the locked transfer state and resumes after unlock. No key stays behind for a transfer: a locked device moves no content. The question before a lock names the transfers that will wait.

## Distinctions

```
lock: Keys leave memory; the device stays enrolled and signed in.
signOut: The account session ends; keys stay protected on the device.
removeDevice: An owner device revokes the grant in the list of devices. The removed device then deletes its keys and caches as [Revocation](./Revocation.md#revocation) states.
forgetBrowser: A browser deletes its own keys, saved uploads and cached previews. Its grant stays until an owner device removes it, and the browser says so.
```
