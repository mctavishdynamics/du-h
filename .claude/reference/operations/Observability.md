# Observability

## Description

What the service measures and logs, and what it never records, so an administrator can investigate a failure without seeing the library.

## Metrics

- Throughput per target, throttling, job age, time to preview, recovery export lag, independent coverage lag, verification age, replica lag, failed restores, free disk and capacity per target.

## Redaction

- Logs, traces, metrics and support bundles never contain bearer grants, query strings of signed URLs, credentials, filenames, paths, EXIF, previews, plaintext digests or keys.
- Failed transfers are identified by opaque session and operation identifiers.

## Rules

- A test checks that logs and outbound storage requests expose only the permitted metadata and ciphertext.
