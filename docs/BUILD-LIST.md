# Build list

The owner asked on 2026-12-24 for everything that the specification names and that was not built, **except direct
transfers that bypass the service** and the comparison of routes that belongs to them. This file is checked again after
each merge until no line is open. An item is `done` only when its specification no longer calls it unbuilt, the code is
merged in `build-out`, and a test shows it. `partly` names what is missing. Nothing is marked done from a report alone.

| Id | Item | Area | State |
| --- | --- | --- | --- |
| S1 | Recovery drill that an owner starts from settings (desktop and command line) | safety | done |
| S2 | Option to lock the vault with the screen lock, off by default | safety | done on Linux; written for macOS and Windows and unproven there (P1, P2) |
| S3 | Choice of a deployment profile at vault creation, confirmation of a weaker guarantee | safety | done |
| S4 | Evidence strip in the rows of the transfers (desktop and web) | safety | done |
| S5 | Events of the daemon, and the device, recovery and settings actions of its interface | safety | done |
| O1 | Metrics of `Observability.metrics` | service | done |
| O2 | Count of bytes and objects of each target, its alert, and its change of routing | service | done |
| O3 | State of a target: active, read-only, draining, retired | service | done (the main storage cannot be drained) |
| O4 | Capability report of a target with date and flags | service | done; no real provider was tested yet, the operator runs `drive-service qualify-target` |
| O5 | Placement policy of a folder, set by a client and followed by new versions; whole or split versions | service | done (the top folder cannot have a policy in format 1) |
| O6 | Separate quotas for permanent data, staging and caches on each server disk | service | done |
| O7 | Machine-readable schema of each protocol version, clients tested against it | service | done |
| W1 | Pause and drain of a worker | media | done |
| W2 | Jobs, failures, cache use and resource pressure of a worker in the devices view | media | done |
| W3 | Worker invitations with job types, resource budgets and an availability schedule (folder scopes: see D1) | media | done; limits at the approval itself only on the command line, else right after it in Devices |
| W4 | Container profile of the worker, apart from the service | media | done; previews in it need a system that lets a container make a sandbox (not Ubuntu 23.10 and later as shipped) |
| M1 | Search in fields extracted from content, with the indexing job and shared encrypted index fragments | media | done |
| M2 | State of an index rebuild in the search view, rebuild started from settings | media | done |
| V1 | Scrub sheet with the poster | media | done |
| V2 | Provisional preview while the original uploads | media | done |
| V3 | Lower-bandwidth proxy, hardware acceleration when available | media | done; hardware encoding was tried on NVIDIA alone |
| T1 | Team sharing: read, contribute and manage for named people | sharing | done |
| H1 | Account lifecycle: invitation, suspension, closure, data export | hosting | done |
| H2 | Owner console with an administrator role | hosting | done (in the web app and on the server; the desktop has no console) |
| H3 | Hosted profiles: customer bucket, mirror with coverage and bytes outstanding, provider only with export | hosting | done; no real provider was tried |
| F1 | Two-way folder synchronization | files | done on Linux; ran in wine for Windows; written for macOS and off there (P1, P2) |
| F2 | Mount of a vault as a file system | files | done on Linux; macOS and Windows have no mount, because they need a driver of somebody else |
| P1 | Desktop client and daemon on macOS | platforms | partly: written and type-checked; it never ran on a Mac. Folder synchronization stays off there until it did, and there is no mount. The steps are in docs/PLATFORMS.md |
| P2 | Desktop client and daemon on Windows | platforms | partly: ran in wine, never on a real Windows. Sandbox, screen lock, notices and window are unproven, and there is no mount. The steps are in docs/PLATFORMS.md |

Not asked for: direct transfers, read grants for them (`requestReadGrant`), route evaluation. Public upload portals,
anonymous links, global deduplication and custom transports are exclusions of the product and not unbuilt work.

Owner decisions that no code settles: project name, domain, license, hosted pricing.

## Design decisions

- **D1, sharing without a new archive format.** Format 1 has one scope for each vault, and it is frozen. A shared folder
  is therefore a vault of its own that belongs to the same owner and shows as a folder in every client. Its people are
  devices with grants of read, contribute or manage in that vault alone, approved by a typed fingerprint like every pairing. Nothing of the
  owner's other files can leak, because no key of them exists there. Turning a folder into a shared one copies it into
  the new vault, re-encrypted, and trashes the first copy only after the new one is verified. The recovery kit of the shared
  vault is kept inside the owner's main vault as an ordinary file, so that the one offline kit still reaches everything.
- **D2, roles.** The service keeps a list of members for a vault, only as a second line behind the signed grants. A
  contributor adds, updates and trashes. An owner device alone purges, signs deletion plans and removes people.
- **D3, synchronization.** A sync never deletes a file on the strength of a missing folder or an unmounted disk, never overwrites two
  sides that both changed (it keeps both), and stops to ask before it carries a large deletion over. Deletions go to trash in the vault.
- **D4, mount.** FUSE on Linux, read-only first and then with writes that go through the ordinary upload contract. The mount serves
  only while the vault is unlocked and goes away with a lock.
- **D5, platforms.** Code for macOS and Windows sits behind the same interfaces as Linux: keystore, local socket or pipe, start
  at sign-in, notices, screen lock. It is `done` only after it was built and run there. What only compiles is `partly`.
- **D6, metrics.** Off by default, on the operator's own address and never on the public one, with no vault, account, file or address in a label.
