# Protocol Conventions

## Description

The rules shared by every network operation between clients and the service, so that independently built clients and services agree.

## Transport

- HTTPS only, with TLS verification on. A native client refuses a service address that is not an https address, sends nothing to it and says so. An http address is allowed for this computer alone: a loopback address, `localhost`, or a name below `localhost` that leads to loopback addresses only.
- A client follows no redirect, so that the account session never goes to another host.
- Control messages are JSON; ciphertext bodies are raw bytes.
- Operations live under a versioned path prefix, starting with v1. The version request names the protocol versions that the service speaks. The wire types that the client and the service share are the contract of version 1.
- The service publishes a machine-readable schema of each protocol version that it speaks, an OpenAPI document below the prefix of the version. It is made from the wire types, and the file of an earlier version stays as it shipped. A test holds the requests of the native and the web client and the answers of the service against it.

## Authentication

- Every operation of the catalog, transfer, device and job protocols carries an account session as [AccessControl](../trust/AccessControl.md#access-control) describes.
- A few requests belong to no operation and carry no session: the version request, the schema, the sign-in configuration, the health requests, the page of the web client with its program files, and the steps of the web sign-in.
- A request that acts for a device also carries a device signature over the method, the path, the digest of the body and a fresh nonce, so a stolen session alone cannot act as a device. [ProtocolMessages](./ProtocolMessages.md#protocol-messages) states all that the signature binds.

## Idempotency

- A state-changing request carries the operation identifier of its logical operation, created once before the first attempt, where that operation has no other identity, and an attempt identifier where attempts differ.
- The other requests settle a repeat by their own identity, such as the job key, the digest of a plan or a record, the lease epoch or the pairing request.
- A repeated request does nothing twice and answers the state that its operation has now, which may be later than the state of the first answer. The same identifiers with different content return a conflict. A repeat of a result that was already published answers stale.
- An unknown outcome after a timeout is resolved by a status query of the operation, never by sending other content.

## Retries

- A client repeats a request that is safe to repeat, or whose outcome a status query, a receipt or the identity of the request settles, when the exchange ends without an answer or the service answers 429 or a server error. It repeats the request with the same identifiers.
- The wait between attempts grows from the backoff base to the backoff cap of [TransferDefaults](../transfer/TransferDefaults.md#transfer-defaults), with jitter, and is at least the retry-after time of the answer when it gives one.
- A refusal that a repeat cannot fix, such as a permission, binding, length or integrity failure, is never repeated.

## Errors

Errors use problem details with a stable machine code, a message for people, and a retry-after time where retrying helps. Codes are listed with each operation. Every refusal has this form, also one from before an operation: unknownOperation for a path that does not exist, methodNotAllowed with the methods that the path has, bodyTooLarge for a body over its bound, and badRequest for what does not parse. A caller without an account session learns no more than unauthorized where the session comes first.

## Versioning

- A client sends the protocol versions it supports. The path prefix names the version of an answer. A request that names no version that the service speaks is refused with unsupportedVersion and the minimum version it needs, and a request that names no version at all is served the version of the prefix.
- A service supports the previous protocol version for at least one release after a new one ships.

## Limits

- A long list comes in pages, and each page names its next position by a value of the data, such as the next revision number, the next segment index or the last job. The devices, the pending pairings and the deletion plans of a vault come whole in one answer.
- A client bounds the answer body that it reads, and refuses an answer that is larger than its bound.
- Request bodies are bounded before reading; a segment body is at most the maximum segment size plus the container overhead. Operations that carry only identifiers have a small bound.
- The service checks the account session and the presence and time of the device signature before it reads a body. A stranger gets the refusal at once, and the service never holds what a stranger sends.

## Authorization

Every operation checks vault, scope, action, device, version and object against the actor in the same query that loads the object, and answers not found when nothing matches.

## Level

JSON, the path prefix and problem details are starting design; the fields and meanings of the operations are required.
