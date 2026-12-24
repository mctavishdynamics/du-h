# Observability

## Description

What the service measures and logs, and what it never records, so an administrator can investigate a failure without seeing the library.

## Metrics

- V1 exposes no metrics. The coverage of each target gives its last answer, its last error, its last complete check, its lag and what is still to copy.
- When metrics are built, they cover throughput per target, throttling, job age, time to preview, recovery export lag, independent coverage lag, verification age, replica lag, failed restores, free disk and capacity per target.

## Channel

ntfy

## Alerts

- The service asks each target regularly whether it answers, with or without an address, and keeps the time it answered last, since when it fails and its last error, so that clients show the state of a target.
- The service tells the owner, at an address that the operator sets, when a target does not answer, a copy stays behind, the check of a target does not finish, damage was repaired, an object has no good copy left, or the restore test of the database backup failed or is overdue.
- A copy stays behind when a copy to a target other than the primary last failed. The check of a target does not finish when the last complete check of that target is more than two days older than the week between the checks of [Replication](../storage/Replication.md#replication).
- A problem must last before it becomes a message. A target that does not answer must fail for the time that the operator sets, and a copy that stays behind for six times that time. An object with no good copy, the check that does not finish, and a restore test that failed or that has not passed for two days are told at once. A repair needs no action, but it is told at once, once for each check that repaired an object.
- A message repeats once a day while the problem lasts, and another one says that it is over. A problem is said to be over only when the owner was told of it. A message counts as sent only when it was accepted, and a message that was refused is tried again at the next pass.
- A message names a target and a count, never a vault, a file or a key. A message about the primary target says that uploads wait. The address is a secret and never appears in a log.
- The address is a topic of ntfy. A message is published to it, with the text of the message as the body, a title that names the kind of message, and a high priority for a problem, a default priority for its end and for a test.
- The operator can send a test message. A configuration without an address refuses it.
- The silence of the server is a problem that the service cannot tell. The deployment gives health checks of the service, the database and the backups, and the operator watches them from outside with a tool of their own. Nothing in the deployment sends that message.

## Redaction

- Logs, traces, metrics and support bundles never contain bearer grants, query strings of signed URLs, credentials, filenames, paths, EXIF, previews, plaintext digests or keys.
- Failed transfers are identified by opaque session and operation identifiers.
- The TLS proxy of a self-hosted deployment keeps session cookies, authorization and signature headers, and the code and state of a sign-in, out of its access log.

## Rules

- A test checks that logs and outbound storage requests expose only the permitted metadata and ciphertext.
