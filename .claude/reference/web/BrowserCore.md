# Browser Core

## Description

The browser build of [ClientCore](../client/ClientCore.md#client-core): one WebAssembly module whose whole interface is one call, a JSON request with one binary attachment beside it.

## Call

- A call names one operation and its fields in a JSON request. The answer is a JSON result, or an error that names its kind and a message, so that the page tells a wrong passphrase from an ended account session.
- A request that is not JSON, names no operation that the module has, or needs a passphrase that it does not carry is an error, and a call that failed changes nothing of the vault.
- Bytes inside the request and the result are base64. Bytes that can be large travel as the one attachment, in and out, so that a sealed segment, a plaintext or a checked index never becomes text.

## Memory

- The module holds one vault at a time: a store in memory with its session and its untested kit, or a session behind the service. It also holds at most one pairing, the uploads that the page started, the whole-file checks that the page runs and the checked indexes of the streaming copies that the page plays.
- The module keeps nothing else. The page keeps the objects of a vault without a service, the device state sealed with its unlock passphrase, the kit until it is tested, the sealed state of an upload between calls, and the head mark of [LockAndUnlock](../keys/LockAndUnlock.md#lock-and-unlock).

## Host

- The page gives the module the secure random bytes of the platform, the clock in seconds since the Unix epoch, a sleep, and one blocking HTTP exchange that carries the method, the URL, the headers and the body of one request and answers its status and its body. The exchange blocks the thread that makes it, so it runs in a dedicated worker only.
- The module refuses an answer larger than the limit that the request set, and reads an exchange that produced no whole answer as a failed request, never as an empty answer.

## Vault

- An operation creates a vault, in memory or behind the service, or opens one from a sealed device state and its unlock passphrase. A vault behind the service takes the head mark with it and raises the verified head, the time of its verification and the state of recovery from the mark; a vault in memory takes the objects of its store. Another operation seals the device state again, and another replaces the connection of an open session when the account session of the page is new.
- The kit of a vault whose recovery is not ready is exported, sealed for the device for the page to keep, given back for the test and made again from a saved kit, as [RecoveryKit](../keys/RecoveryKit.md#recovery-kit) and [VaultCreation](../keys/VaultCreation.md#vault-creation) describe. An operation reports the status of the vault: its head, the digest of the head and the state of its recovery.

## Views

- For a vault behind the service the module answers the tree, fact, version, trash, search, preflight and change operations that the desktop daemon answers too, from the same code of [ClientCore](../client/ClientCore.md#client-core): a folder with its path and its entries, the facts of named items, the versions of an item, the trash with the days left, a query with the count that the index covers, and the changes of one item or of several in one revision.
- A vault in memory answers the listing of the client core, its changes by path, and one upload of a listing of folders and files, which becomes one revision.
- The module also reports the coverage of the vault and the deletion plans of the service, cancels a plan, and writes a snapshot and a head checkpoint of the revision that it verified.

## Uploads

- An upload behind the service starts with its folder, its name, its size and the time of the file. The module reserves the bounds at the service and answers the geometry of [BrowserLimits](./BrowserLimits.md#browser-limits). A vault in memory takes the segment size and the window size that the page names, within the limits of the format, and otherwise the defaults of the client core.
- The page reads the file in the order of the segments. For each segment the module fingerprints the plaintext in that order, seals and signs it, and hands the sealed bytes to the page as the attachment. The page sends them and gives the receipt back, and the module counts the segment only when the receipt names the bytes that it sealed. It signs the same sealed bytes again on request, so that an uncertain send repeats identical bytes.
- After each receipt the module answers the state of the upload sealed for the device, which the page keeps. An upload that a later page resumes from that state gets the chosen file again: the module checks each confirmed segment against the length and the digest that it sealed.
- A finished upload needs a receipt for every segment. The module builds the manifest once, writes it, and commits the version under the name that the folder holds then: a free name, a new version of the file of that name, or a numbered name beside it, as the owner chose. Without a choice that fits, the upload fails with the name collision. A commit whose reply was lost is repeated with the same manifest, which the catalog then holds.
- A canceled upload fences its session at the service, as [UploadContract](../transfer/UploadContract.md#upload-contract) describes.

## Reads

- For a version the module answers the plan of its segments, signs the request for one segment object, and opens the segment that the page fetched. It authenticates the ciphertext against the manifest and the version key, and answers the plaintext as the attachment.
- A file that the page downloads is compared with the whole-file digest of its manifest. The page gives the plaintext in pieces and the module answers whether the whole matched.
- For a picture or a video the module signs the request for the sidecars of a version, chooses the sidecar of the role that the page shows and answers its payload. For a streaming copy it answers the plan of the pieces, signs the request for one piece and opens the piece that the page fetched, after checking it. A page may publish previews that its own image decoder made, which the module seals as sidecars of the recipe of the file under the job key, and may ask the service for the derivatives of a version that no client made.

## Devices

- The module pairs the browser as [DevicePairing](../keys/DevicePairing.md#device-pairing) describes, reports the state of the pairing and, on approval, opens the vault of the grant. A second request replaces the pairing in progress.
- An owner device approves a request with the code that the page typed and a label, rejects a request, lists the pending requests and revokes a device. A device whose grant holds no manage capability sees its own grant only, from the history that it verified, and asks the service for no list of devices.

## Reader

- With a kit alone and the objects of one or more copies of a storage root, the module reports what [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader) finds, with the findings and the reading rules of [ReaderFindings](../recovery/ReaderFindings.md#reader-findings): the vault, the verified head and its freshness, the snapshots, and every retained version of every file with the digest of its plaintext or the finding that kept it unreadable.

## Rules

- No operation gives a private key to the page. The seeds, the scope access key, the catalog key and the version keys of [UploadContract](../transfer/UploadContract.md#upload-contract) stay inside the module.
- An operation that the grant of the device does not allow is refused: the module refuses it where the verified history shows the capability, and the service refuses it otherwise.
