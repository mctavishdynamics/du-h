# Customer Storage

## Description

A storage that belongs to an account and not to the operator, to which the service writes the vaults of that account and no others. It is what the hosted profiles of [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles) stand on.

## Phase

managed-hosting

## Setting

- An account names at most one S3-compatible bucket with its endpoint, region, folder and credentials, and says how the service uses it, as bucket or as mirror. It can replace the credentials and take the storage away.
- The service first writes a mark there, reads it back and lists it. A storage that does not answer, or that shows the mark of another storage, is refused and changes nothing.
- Each vault that the account owns is written there, with its shared folders. A vault of another account never is.

## Kinds

### Bucket

- The storage of the customer is part of the publication. A change becomes visible, and a client says that it is saved, only after its objects, manifests and records are there and were read back.
- When it is added to vaults that exist, it is filled first, as a mirror is. Clients say so until it holds everything.
- While it does not answer, new changes wait. The clients show why, and the account can turn it into a mirror.

### Mirror

- The storage of the customer follows the visible history, in the order of the revisions, as [Replication](./Replication.md#replication) describes for a replica. A change does not wait for it.
- Each client shows the last revision that it covers and the bytes that are still to be copied.

## Copies

- It gets the objects, the manifests, the revisions and the other signed records in the published layout. It gets no previews, which clients can make again.
- The service keeps its own copy too, from which it serves the clients.
- The service never deletes there. A cleanup and a closure of [AccountLifecycle](../trust/AccountLifecycle.md#account-lifecycle) leave it alone, so that neither an error nor the operator can take the way out away. The client says that purged files stay there, encrypted, until the customer deletes them.
- The service reads each copy back once and does not look at old ones again. The independent check of the daemon does. A storage that lost something is filled again after the customer removed and named it once more.
- Each storage of a customer is written by a work of its own, so that a slow or dead one holds up no other account.

## Credentials

- The service seals the credentials with a key from a secret of its configuration before they enter the database. A backup of the database alone does not open them. Without that secret the service accepts no storage of a customer.
- No answer, log, metric, audit record or data export contains them, also not to the account that gave them.
- The client advises credentials that can read, write and list and not delete, and other ones for the read path of the daemon.

## Addresses

- The endpoint is an https address with the name or the address of a host, and without a user name, query or fragment.
- The service connects only to public addresses. It looks at each address to which the name leads at the moment of each connection, so that a name that changes later does not lead inside. Loopback, private, link-local, shared, documentation, multicast and reserved addresses are refused, also inside an IPv6 address. It follows no redirect and uses no proxy.
- An operator whose customers keep their storage in the same private network can allow such addresses and http in the configuration.
- What the client learns of a failure is a short sentence and the status, never the body of an answer.
