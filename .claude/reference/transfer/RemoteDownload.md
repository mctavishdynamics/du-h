# Remote Download

## Description

How a person lets the server download a file from the web straight into the vault. A program beside the service reads the link and encrypts what comes, and a device of the vault signs it. The person downloads and uploads nothing. In the same way it unzips a ZIP file that is in the vault already.

## Limits

```
lookedAtAtOnce: 4
downloadsAtOnce: 3
waitingAtMost: 200
heldMebibytes: 64
filesInAnArchive: 5000
redirects: 5
stillSeconds: 60
attemptsAfterABreak: 8
longestHours: 24
silentMinutes: 3
oneDeviceSeconds: 120
```

## Permission

- It is off on every server until its operator switches it on. A deployment without a fetcher behaves as if this did not exist, and the clients offer nothing.
- The person gives one link and chooses a folder. The clients say, where the link is entered, that the server sees the link and the contents while they pass through it, and that the website sees the address of the server.
- Only a device that holds contribute under [CapabilityMatrix](../trust/CapabilityMatrix.md#capability-matrix) can ask for a look or a download, because the server connects to whatever it names.

## Link

- A link is a direct address of a file with http or https. A page about a file, a torrent and a website that wants a login are not among them, and an answer that is a web page is named as one before the person starts it.
- A user name or a password in a link is refused.
- The client first asks for a look. It answers with the name, the size and the type, and for a ZIP file with the list of what it holds. Nothing is stored by a look.
- The name comes from the website, else from the end of the link. It is made to fit [NodeNames](../names/NodeNames.md#node-names), and the person can change it.
- A website that does not tell the size gets a download only when the file is at most 64 MiB, which the fetcher holds in memory. A larger one is refused with that reason, because its place in the quota cannot be reserved.

## Unzip

- When the look finds a ZIP file, the client offers to unzip it, says how many files and bytes that makes, and what it would leave out. The person decides. Without unzipping, the ZIP file itself is saved.
- Each file inside becomes a file of the vault with a version key of its own. The ZIP file is not kept, and the clients say so.
- They go into a new folder named after the ZIP file. When all of them are in one folder inside it, that folder is the new one. A taken name gets a number, and nothing in the vault is replaced or merged.
- An entry with an absolute path, a step to the folder above, or a name that [NodeNames](../names/NodeNames.md#node-names) refuses is left out. So are links, special files, encrypted entries, a second entry with the same path, and entries with a compression other than stored and deflate. The look counts each kind, and the client shows it.
- The size that the list of the ZIP file declares is what the quota reserves. An entry that unpacks to another size or another checksum than declared ends the download with that reason, so a small file cannot unpack without end.
- An archive with more than 5000 files is offered as the ZIP file only.
- A ZIP file has its list at its end. When the website sends no parts of a file, the fetcher holds one of up to 64 MiB in memory for this, and a larger one is offered as the ZIP file only. Whether a website sends parts shows only when it is asked for a place inside the file: some send the whole file for a part that begins at its start.

## Unzip Stored

- A person can let the server unzip a ZIP file that is in the vault. Everything under unzip holds here too, but the ZIP file stays in the vault, and the new folder goes beside it unless the person chooses another.
- For this the client lends the fetcher the version key of that one version, sealed for the key of the fetcher, first for a look at the list and then with the order. It never lends a scope access key, a catalog key or a signing key.
- The person agrees before the first look, in words that say that the server can read this ZIP file and what is in it until it is done. The permission is for one version and one unzipping. The next ZIP file asks again.
- The device needs read and contribute under [CapabilityMatrix](../trust/CapabilityMatrix.md#capability-matrix). The service gives the fetcher the manifest and the encrypted segments of that version alone, through the ticket of the look or of the order, which ends with it.
- The fetcher compares the manifest with the digest that the client gave, and verifies each range as every reader does.
- The record names the version and holds no key of it. When the fetcher lost the order, the device that starts it again lends the key again, for the same version, without asking.
- The device where the person agreed signs that, over the vault, the file, the version and the identifier of this download, and the record holds the signature. Anyone can encrypt a record for the vault, also the service. So a device lends the key again only when the signature is of a device that holds read and contribute now, and is for this download. It signs anew for the one that takes its place. Without a good signature it lends nothing and says that the person can unzip the file again.
- The fetcher holds the key in memory only, and drops it with the look or the order.

## Fetcher

- The fetcher is a program and a container of its own, apart from the converter, which has no way to the internet. It has no database, no credential of a storage and no volume. It reaches the service and the internet, and nothing else of the deployment.
- It makes a key pair in memory when it starts. A link, and an order with it, is encrypted for that key. The service relays them and can open neither.
- For each file, the order holds the public recipient of a fresh version key of [KeyRoles](../keys/KeyRoles.md#key-roles), and never the key. The fetcher can encrypt for a file. It can open nothing that is stored, except a ZIP file that a person lent it under unzipStored.
- It cuts, encrypts and hashes the contents while they come, as [UploadContract](./UploadContract.md#upload-contract) describes for a client, and gives the service only encrypted segments. Lengths, digests and times of a file are encrypted for its version key. No plaintext is written to a disk.
- The container has no swap and writes no core dump. No log of the fetcher or the service holds a link, a name or a size of the contents.

## Addresses

- It connects only to addresses that are public. Loopback, private, link-local, shared, multicast and reserved ones are refused, also inside an IPv6 address that carries an IPv4 one. Each address that a name resolves to is checked, and the connection goes to the checked address and to no later answer of the name.
- Every redirect is checked in the same way, at most 5 of them, and none leads from https to http.
- Only the ports 80 and 443 are used. It takes no proxy from its environment, keeps no cookie, and sends no header that names the deployment, the account or the vault.

## Download

- The service opens one [UploadSession](./UploadSession.md#upload-session) for each file and reserves its space before anything is fetched. A download that does not fit is refused with quotaExceeded.
- A ticket lets the fetcher write encrypted segments into these sessions and nothing else. The service checks and stores each one like that of a client, and knows of the ticket only its digest.
- At most 3 downloads run at once, and others wait in their order.
- When the connection breaks, or nothing comes for 60 seconds, the fetcher goes on from that place, at most 8 times without progress. It does so only when the website sends parts of a file and says that the file is the same. Else the download fails with that reason.
- The order exists only in the memory of the fetcher. After its restart the download waits until a device of the vault is open, which starts it again from the beginning, without asking and with new version keys.
- A cancel ends the download at once, fences its sessions, and leaves the encrypted segments to the staging cleanup of [GarbageCollection](../storage/GarbageCollection.md#garbage-collection).

## Signing

- The service, the fetcher and the operator cannot put a file into the vault. A device that holds contribute signs the manifests and the revision, in one revision for all files of an archive.
- What a device needs for that, the link, the folder, the names and the version keys, is one record that is encrypted for the scope access key of the vault. The service keeps it until the download ends. Any device of the vault with contribute can therefore finish what another one began, and one at a time does, for 120 seconds before another may.
- A device looks for finished downloads while it is open and unlocked. The daemon of the desktop does so without its window. While every device is closed or locked the download goes on, and the file appears in the vault when one is open again.
- A record from an earlier access epoch is not finished: a removed device may know its version keys. The download starts again under the present epoch.
- The device compares the encrypted segments with the receipts of the service, as for its own upload. The contents are what the fetcher says that the website sent, and no device can prove more.
- A folder that is gone or in the trash is replaced by the top of the vault, and the client says so.

## Showing

- A device that started one asks for its state at once and every few seconds, so that the words follow what the server does.
- Every device of the vault shows it among the transfers, by name, with how much has come, the website, and its state: waiting, downloading, waiting for a device, saving, or failed with the reason. The [TransferJob](./TransferJob.md#transfer-job) of a computer is another thing, since no computer moves the bytes.
- A failure stays until a person dismisses it or tries again.

## Risks

- Whoever controls the server while a file passes through can read and copy it, and can change it. What is stored cannot be opened by them later. That the fetcher keeps nothing is a property of this program, which nobody can prove from outside.
- They can also keep the version key of a ZIP file that was lent, and open the encrypted segments of that version for as long as they have them. It opens no other version. The fetcher reaches the internet, which the converter of videos does not.
- The clients say this in plain words where the link is entered, and before a ZIP file is lent.
