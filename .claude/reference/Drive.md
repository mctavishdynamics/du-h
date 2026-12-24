# Drive

## Description

A self-hostable drive for very large files whose clients encrypt before the first network hop. The service manages ciphertext, quotas, authorization and coordination, and never holds decryption authority, so the owner can leave the product and still read every retained file.

## Working Name

the drive

## Objective

The clean-machine restore defines the product. An owner who lost the application, its operator, the database, the identity provider, every enrolled device and the account password restores every retained path and version, with exact bytes, from independent read access to the raw objects, one offline recovery kit and the open-source reader. Close behind it: an interrupted transfer continues without wasting completed work, and the result is quickly found and previewed on another authorized client.

## Scope

Explicit uploads and downloads of files and folders, a fast web file manager, a native desktop client with a durable per-user daemon, the standalone reader, an optional headless client, and one service that grows from one server to several storage targets without reorganizing a tree. v1 serves one owner with several personal devices in a [Vault](./catalog/Vault.md#vault).

## Excludes

- Global deduplication.
- Public upload portals and anonymous links.
- Custom transport such as UDP, QUIC tuning or channel bonding.
- A distributed control plane and cross-region write races.
- Permanent playback proxies for every video.
- Any server, operator or support path that decrypts user data.

## Excluded Phase

deferred

## Parts

### Desktop

[DesktopApp](./desktop/DesktopApp.md#desktop-app)

### Web

[WebApp](./web/WebApp.md#web-app)

### Service

[Service](./service/Service.md#service)

### Worker

[HeadlessClient](./worker/HeadlessClient.md#headless-client)

### Reader

[RecoveryReader](./recovery/RecoveryReader.md#recovery-reader)

## Communication

- Clients and the headless client talk to the service over HTTPS, and to storage only through ciphertext grants or the relay.
- The desktop GUI and CLI talk to their daemon over local IPC.
- The reader talks to nothing but storage.
- All parts live in one repository and share the Rust client core.

## Deployment

[DeploymentProfiles](./deployment/DeploymentProfiles.md#deployment-profiles)

## Trust

- [ThreatModel](./trust/ThreatModel.md#threat-model)
- [CapabilityMatrix](./trust/CapabilityMatrix.md#capability-matrix)

## Phases

- v1 is everything without a phase tag.
- [TeamSharing](./sharing/TeamSharing.md#team-sharing) belongs to its phase.
- The managed offer belongs to managed-hosting: several accounts with the lifecycle of [AccountLifecycle](./trust/AccountLifecycle.md#account-lifecycle), the [OwnerConsole](./interface/OwnerConsole.md#owner-console) and the hosted profiles.

## Delivery

[DeliveryPlan](./qualification/DeliveryPlan.md#delivery-plan)

## Levels

[RequirementLevels](./conventions/Conventions.md#requirement-levels) say how firm each statement is. A statement without a level is required.

## Technology

```
desktop: Rust, GPUI, Linux first
daemonJournal: SQLite
web: SolidJS, Zag.js, TypeScript and Vite
sharedCore: Rust, native and WebAssembly
service: Rust, Tokio, Axum, PostgreSQL, Caddy and Docker Compose
storage: Apache object_store, private S3-compatible targets and server-local files, Hetzner first
processing: libvips and FFmpeg on native endpoints, browser media APIs where supported
integrity: BLAKE3 on clients, authenticated encryption and signatures from maintained libraries
```

## Open Product Decisions

The project name, domain, license, hosted pricing and desktop platforms beyond Linux are open.
