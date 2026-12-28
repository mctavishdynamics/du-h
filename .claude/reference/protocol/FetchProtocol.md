# Fetch Protocol

## Description

The operations of a [RemoteDownload](../transfer/RemoteDownload.md#remote-download), under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions). The service relays the encrypted parts and reads none of them.

## Operations

```
describeFetcher:
  needs: The vault.
  returns: The public key of the fetcher that runs now, and whether it unzips files of the vault. noFetcher when the deployment has none, or it does not answer.
look:
  needs: The link and a public key for the answer, encrypted for the fetcher. For a ZIP file of the vault, its version key in the place of the link, and beside it, for the service, the version.
  returns: What is at the link or in the ZIP file, encrypted for that key.
  errors: fetcherBusy; fetcherRestarted when it was encrypted for an earlier key; linkSlow when the website takes too long to answer.
startFetch:
  needs: An identifier that the client chose, the order encrypted for the fetcher, the record encrypted for the vault, and the geometry of each file. For a ZIP file of the vault also its version. A download that starts again names the one that it replaces, which ends in the same step.
  returns: The download with one [UploadSession](../transfer/UploadSession.md#upload-session) for each file. The same identifier returns the same download.
  errors: quotaExceeded, fetcherBusy and fetcherRestarted; notFound when another device replaced or ended the former one already.
listFetches:
  needs: The vault.
  returns: Each download with its record, state, reason, bytes, and which files arrived.
takeFetch:
  needs: The download.
  returns: Its sessions and the encrypted facts of each file. The sessions belong to this device from then on. fetchTaken while another device is at it.
endFetch:
  needs: The download. A device that finished it names its lease, so that it ends no download that another device has taken since.
  returns: Nothing. Sessions without a visible version are fenced, and the fetcher stops.
```

## Rules

- Each operation needs a device with contribute, and one that names a version also needs read.
- With the ticket of a look or a download that names a version, the fetcher reads the manifest and the segments of that version.
- The fetcher writes segments, facts, progress and the end of a download with a ticket. The ticket is never given to a client.
- A client that asks an older service gets notFound, and offers nothing.
