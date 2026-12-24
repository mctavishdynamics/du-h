# Browser Core

## Description

The browser build of [ClientCore](../client/ClientCore.md#client-core): one WebAssembly module whose whole interface is one call, a JSON request with one binary attachment beside it.

## Call

- A call names one operation and its fields in a JSON request. The answer is a JSON result, or an error that names its kind and a message, so that the page tells a wrong passphrase from a removed device.
- A request that is not JSON, names no operation that the module has, or needs a passphrase that it does not carry is an error.
- Bytes inside the request and the result are base64. Bytes that can be large travel as the one attachment, in and out, so that a sealed segment or a plaintext never becomes text.

## Memory

- The module holds one vault at a time, as a session behind the service, with its kit while that is untested. It also holds at most one pairing, the uploads that the page started and the whole-file checks that it runs.
- The module keeps nothing else. The page keeps the device state sealed with its unlock passphrase, the kit until it is tested, the sealed state of an upload between calls, the head mark of [LockAndUnlock](../keys/LockAndUnlock.md#lock-and-unlock) and what it verified of the history.
- A build for the fixtures and the tests can also hold a vault in memory without a service. The page is delivered without it.

## Host

- The page gives the module the secure random bytes of the platform, the clock in seconds since the Unix epoch, a sleep, and one blocking HTTP exchange that carries the method, the URL, the headers and the body of one request and answers its status and its body. The exchange blocks the thread that makes it, so it runs in a dedicated worker only.
- An exchange that produced no whole answer is a failed request, never an empty answer.

## Own Records

- What the page writes down for this browser, which is the state of an upload and the names of the files that wait, is sealed for the key of this device alone. No other device opens it, and it opens after a change of the vault keys.
- A record of an earlier version, sealed with a catalog key of the vault, still opens.

## Uploads

- The page reads the file in the order of the segments. For each segment the module fingerprints the plaintext in that order, seals and signs it, and hands the sealed bytes to the page as the attachment. The page sends them and gives the receipt back, and the module counts the segment only when the receipt names the bytes that it sealed. It signs the same sealed bytes again on request, so that an uncertain send repeats identical bytes.
- An upload that a later page resumes gets the chosen file again. The module checks each confirmed segment against the length and the digest that it sealed.
- A finished upload needs a receipt for every segment. It carries what the owner saw at the destination, which is the version that a new version replaces and the names beside it that only look alike. When another version is there, the upload fails with the name collision and the page asks again, unless it is the conflict of another device that [CatalogMutation](../catalog/CatalogMutation.md#catalog-mutation) puts beside the file.
- A canceled upload fences its session at the service, as [UploadContract](../transfer/UploadContract.md#upload-contract) describes.

## Reads

- For a version the module answers the plan of its segments, signs the request for one segment object, and opens the segment that the page fetched. It authenticates the ciphertext against the manifest and the version key, and answers the plaintext as the attachment.
- A page may publish previews that its own image decoder made, which the module seals as sidecars of the file.
- A purge drops the derivatives of what it purged at once. When that fails the purge stands, and the next deletion plan drops them.

## Devices

- The module pairs the browser as [DevicePairing](../keys/DevicePairing.md#device-pairing) describes, and on approval opens the vault of the grant.
- A device whose grant holds no manage capability sees its own grant only, from the history that it verified.
- A device that was removed, as [Revocation](../keys/Revocation.md#revocation) describes, gets an error of a kind of its own, and only when the signed history that it verified holds the removal. The word of the service alone is a refusal and never a removal.

## Reader

- With a kit alone the module says whether it opens and which vault it names. A kit of a format that the module does not know is named as unsupported, not as a wrong key. Given the objects of a storage root too, it reads them, as [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader) does.
- The kit of a vault whose recovery is not ready is exported, kept sealed for the device and tested, as [RecoveryKit](../keys/RecoveryKit.md#recovery-kit) describes.

## Rules

- No operation gives a private key to the page.
- The segments follow the size of [BrowserLimits](./BrowserLimits.md#browser-limits), and no request can ask for a larger one.
