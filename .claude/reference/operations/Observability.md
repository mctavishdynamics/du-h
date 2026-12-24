# Observability

## Description

What the service measures and logs, and what it never records, so an administrator can investigate a failure without seeing the library.

## Metrics

- The coverage of each target gives its last answer, its last error, its last complete check, its lag, its free space and what is still to copy.
- The service gives numbers in the text format of Prometheus, when the operator switches them on. They are off by default, on an address of their own that is a loopback address unless the operator sets another one, and never on the address of the service. Whoever reaches that address is not asked who they are.
- They cover throughput per target, throttling, job age, time to preview, recovery export lag, independent coverage lag, verification age, replica lag, failed restore tests, free disk and capacity per target.
- A label is the identifier of a target from the configuration, or one of a fixed list of words. No label and no value names a vault, an account, a device, a file or an object.
- A number that the service does not know is left out and is not shown as zero. An address for the numbers that cannot be used never stops the service.

## Channel

ntfy

## Alerts

- The service asks each target regularly whether it answers, with or without an address for messages, and keeps the time it answered last, since when it fails and its last error, so that clients show the state of a target.
- The service watches its storage targets and tells the owner, at an address that the operator sets, when a target does not answer, a copy stays behind, the check of a target never ended or does not finish, damaged or vanished objects were restored, an object could not be read, an object has no good copy left, the backups of the database are switched off or stood still for a day, or their restore test failed or is overdue. An operator who backs up the database in another way can switch the message about switched off backups off.
- The owner also hears when a disk or a bucket with a known size is nearly full, first at 80 percent, unless the operator sets another number, and again at 95 percent, when objects are missing for the second copy, when snapshots or previews cannot be copied, when a restored database leaves objects unexplained, and when a vault takes no change until its history is repaired.
- A problem must last before it becomes a message. A message repeats once a day while the problem lasts, and another one says that it is over. A problem is said to be over only when the owner was told of it. A message counts as sent only when it was accepted, and a message that was refused is tried again at the next pass.
- A message names a target and a count, never a vault, a file or a key. Its address is a secret and never appears in a log.
- A database that takes no changes is told without its help: the state of that alert is in memory.
- Work in the background that breaks is logged and starts again. When it shows no sign of life for an hour, the health of the deployment fails and the owner is told.
- The public health route answers from what the service noted before and asks no storage. It tells a stranger only whether the database, the main storage and the copies are well. Names of targets are for the operator on the server itself.
- The address is a topic of ntfy, or of anything that takes the same: the text of the message is the body, a title names the kind of message, and the priority is high for a problem and default for its end and for a test.
- The operator can send a test message. A configuration without an address refuses it. It needs neither the database nor a storage.
- The backups, the containers and the server itself are watched from outside the service. The silence of the server is a message too: at a second address that the operator sets, the service gives a sign of life every five minutes while the database takes changes and the main storage answers. Who watches that address tells the owner when the signs stop. This address is a secret like the first one.

## Redaction

- Logs, traces, metrics and support bundles never contain bearer grants, query strings of signed URLs, credentials, filenames, paths, EXIF, previews, plaintext digests or keys.
- Failed transfers are identified by opaque session and operation identifiers.
- The storage of a customer appears in a log by its opaque identifier and with the kind of its failure, never with its bucket or address, and in no metric.
- The TLS proxy of a self-hosted deployment keeps session cookies, authorization and signature headers, and the code and state of a sign-in, out of its access log.

## Rules

- A test checks that logs and outbound storage requests expose only the permitted metadata and ciphertext, and that the metrics hold no identifier but those of the targets.
