# Account Lifecycle

## Description

How an account with storage of its own comes to a service that takes several accounts, how it is suspended and closed, and how a person takes everything along. No step of it gives a key, a grant or a device.

## Phase

managed-hosting

## Configuration

- A deployment takes several accounts only when its configuration says so. Without that setting it stays the deployment of one owner that [AccessControl](./AccessControl.md#access-control) describes, and nothing of it changes.
- When the setting is added, each account that has a vault keeps it and counts as an account of the deployment. So does the owner that the configuration names.

## Invitation

- An administrator invites an account with a code that is given to the person outside the service. The service keeps only a digest of its secret. The code works once, for the account that uses it first, within 7 days, and can be withdrawn before.
- A code that is wrong, used, withdrawn or too old gets one and the same refusal. An account that has storage already leaves the code unused.
- An account without an invitation creates no vault, and is not told where the service stores or who else has an account.
- Being a member of a shared folder of [TeamSharing](../sharing/TeamSharing.md#team-sharing) is not an account with storage of its own. It needs no invitation of an administrator, and it ends or changes with none of the steps here.
- An invitation can name the quota of the account. Without one, the quota of the configuration counts.

## Suspension

- An administrator suspends an account and lifts that again. It deletes nothing, and no deletion plan of the account runs meanwhile.
- A suspended account stores nothing new. The service refuses new vaults, uploads, versions, previews and invitations with accountSuspended.
- It keeps its sign-in, and it reads, downloads, takes its data export and closes its account as before, because the encrypted files belong to the person and are never held to enforce a claim.
- It also keeps every signed change that stores no file. An owner who lost a device can remove that device on the same day, whatever the operator has against the account.
- A copy to a storage of the customer goes on, so that a suspension never makes the way out older.
- For the members of its shared folders the same holds. They read, and add nothing. They are told that the storage of the folder takes nothing new, and not why.
- What the account does in a folder of another owner is a matter of that owner, so a suspension does not touch it.

## Closure

- The account itself or an administrator asks for the closure. The request names each vault that will be lost, and is refused when another vault came meanwhile.
- Before it, the client says which vaults and shared folders are lost, how many people lose access to them, and which revision of each the last confirmed independent copy reaches. Where there is none, it says that nothing is left afterwards.
- The closure waits 30 days. In that time the account is as a suspended one: it reads and exports, and stores nothing new. Each client shows the day.
- Who asked can take it back until that day, and an administrator can take back every closure. Then the account is as before, also suspended when it was.
- After the day the service gives up the vaults of the account in one transaction that looks once more whose they are and whether the time is over. From then on they answer not found. The stored objects go the way of [GarbageCollection.closure](../storage/GarbageCollection.md#closure).
- It never touches a vault of another account, nor what a storage of the customer holds, as [CustomerStorage](../storage/CustomerStorage.md#customer-storage) states. The credentials of that storage are forgotten.
- A deployment whose configuration takes several accounts no longer finishes no closure, because nobody could take it back. The waiting time begins again when it takes them again.
- A restored database begins the waiting time of each closure again, because the backup can be older than the moment in which somebody took it back. [DatabaseOperations](../operations/DatabaseOperations.md#database-operations) describes the restore.
- A closed account can be invited again and then begins empty.

## Data Export

- An account gets everything that the service holds about it, in every deployment and in every state before the end of a closure.
- The ciphertext of each vault that it owns comes as a recovery root in the published layout, with every record and object at its key. The [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader) restores from that folder with the kit alone.
- The records of the account come as one readable JSON file: the account and its state, its vaults with sizes, revisions and copies, the devices, the people of its shared folders by their identifiers, its memberships, its web sessions by their times, its storage without credentials, and what administrators did with the account.
- The account session is enough for it, without a device, because the person who lost every device and still has the kit needs exactly this. What it gives is ciphertext, which the session does not open.
- A member of a shared folder gets no export of it. It belongs to the data of its owner.
- The desktop daemon writes it into a folder, compares each file with its digest, and goes on where an earlier export stopped. A repeated export into the same folder brings it up to date. The folder can then be a read path of [DeploymentProfiles.independentAccessCheck](../deployment/DeploymentProfiles.md#independent-access-check).
- The browser gives the records and leads to the desktop and the command line for the files, because it cannot keep a folder of any size.

## Local Commands

- Whoever has the server can invite, list, suspend, close and take back with commands on the server, beside the running service.

## Invitation Days

7

## Invitation Secret Bytes

32

## Closure Days

30

## Level

The two times are author defaults.
