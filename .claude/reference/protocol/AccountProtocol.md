# Account Protocol

## Description

The operations on an account itself and those of the console. They act for the account of the session and for no device, so that a person without a device can use them.

## Operations

```
getAccount:
  returns: Whether the deployment takes several accounts, whether the account has storage here, its state with the times of a closure and who asked for it, whether it is an administrator, its quota, its vaults with the bytes, the head, the people and the last confirmed independent copy of each, and its [CustomerStorage](../storage/CustomerStorage.md#customer-storage) with coverage, bytes outstanding and problem, without credentials.
acceptAccount:
  needs: The secret of an invitation. It is consumed once.
  errors: notFound for a wrong, used, ended or withdrawn one, without a word on which of them it is. alreadyAccount leaves it unused.
closeAccount:
  needs: The identifiers of all vaults that will be lost.
  errors: vaultsChanged, when these are not all vaults of the account.
reopenAccount:
  errors: administratorClosed, when an administrator asked for the closure.
setStorage:
  needs: The use, the endpoint, the region, the bucket, the folder and the credentials. Without credentials those that are there stay, as long as the place is the same.
  errors: storageRefused with a short reason, storageNotOffered on a deployment that keeps no credentials.
removeStorage:
  does: Forgets the storage and its credentials. What is there stays.
getRecords:
  returns: The records of the account as [AccountLifecycle.dataExport](../trust/AccountLifecycle.md#data-export) names them.
listExport:
  needs: A vault that the account owns, and a cursor.
  returns: The keys of the recovery root of the vault, with the digest and the length of each file where it is known.
readExport:
  needs: One of these keys.
  returns: The exact bytes.
console:
  needs: The administrator role of [AccessControl.administrators](../trust/AccessControl.md#administrators).
  returns: One section of the [OwnerConsole](../interface/OwnerConsole.md#owner-console), or the changed account.
  errors: administratorRequired.
```

## Rules

- Each of these operations refuses a request without a session first, so that a stranger does not learn what the deployment offers.
- A deployment of one owner answers getAccount, getRecords, listExport and readExport, and refuses the others with notHosted.
