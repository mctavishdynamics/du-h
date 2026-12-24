# Protocol Conventions

## Description

The rules shared by every network operation between clients and the service, so that independently built clients and services agree.

## Transport

- HTTPS only, with TLS verification on.
- Control messages are JSON; ciphertext bodies are raw bytes.
- Operations live under a versioned path prefix, starting with v1. The service publishes a machine-readable schema of each protocol version, and conformance tests of clients run against it.

## Authentication

- Every request carries an account session as [AccessControl](../trust/AccessControl.md#access-control) describes.
- A request that acts for a device also carries a device signature over the method, the path, the digest of the body and a fresh nonce, so a stolen session alone cannot act as a device.

## Idempotency

- Every state-changing request carries the operation identifier of its logical operation, created once before the first attempt, and an attempt identifier where attempts differ.
- A repeated request with the same identifiers returns the original result. The same identifiers with different content return a conflict.
- An unknown outcome after a timeout is resolved by a status query of the operation, never by sending other content.

## Errors

Errors use problem details with a stable machine code, a message for people, and a retry-after time where retrying helps. Codes are listed with each operation.

## Versioning

- A client sends the protocol versions it supports; the service answers with the one it chose or with unsupported version and the minimum version it needs.
- A service supports the previous protocol version for at least one release after a new one ships.

## Limits

- Every list is paginated by an opaque cursor.
- Request bodies are bounded before reading; a segment body is at most the maximum segment size plus the container overhead. Operations that carry only identifiers have a small bound.
- The service checks the account session and the presence and time of the device signature before it reads a body. A stranger gets the refusal at once, and the service never holds what a stranger sends.

## Authorization

Every operation checks vault, scope, action, device, version and object against the actor in the same query that loads the object, and answers not found when nothing matches.

## Level

JSON, the path prefix and problem details are starting design; the fields and meanings of the operations are required.
