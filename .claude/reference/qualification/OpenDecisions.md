# Open Decisions

## Description

The decisions that still need evidence or a choice of the owner, each with its owning declaration and how it gets resolved.

## Decisions

```
format: Container, signature encoding, browser parity and reader portability, owned by [FormatQualification](../archive/FormatQualification.md#format-qualification); resolved by its gates and a written decision.
protocol: Publication, grant verification and snapshot pruning under crashes, replay and concurrent writers; resolved by external review and the [FaultMatrix](./FaultMatrix.md#fault-matrix).
sizes: Segment and range sizes, parallelism, caching, owned by [TransferDefaults](../transfer/TransferDefaults.md#transfer-defaults) and [SparseReads](../archive/SparseReads.md#sparse-reads); resolved by the [BenchmarkProtocol](./BenchmarkProtocol.md#benchmark-protocol).
routes: Whether the relay is the bottleneck, and then the route from Thailand, owned by [RouteEvaluation](../operations/RouteEvaluation.md#route-evaluation), and [DirectTransfers](../transfer/DirectTransfers.md#direct-transfers). Both are deferred until a measurement shows it.
names: The collision key and sibling rule of [NodeNames](../names/NodeNames.md#node-names); resolved by format review before fixtures freeze.
browser: Memory ceilings, background limits and hardware encoder support; resolved by measured runs on the supported browsers.
retention: Retained versions, backup retention and deletion grace of [RetentionDefaults](../storage/RetentionDefaults.md#retention-defaults); the owner decides.
witnesses: Whether to run a witness service, owned by [FreshnessWitness](../publication/FreshnessWitness.md#freshness-witness); the owner decides.
later: Worker trust on hosted machines, and the costs of independent hosted replicas; decided when a hosted offer is planned. The authority over a shared folder is settled by [TeamSharing](../sharing/TeamSharing.md#team-sharing), and what is left after the end of a provider by [DeploymentProfiles.hosted](../deployment/DeploymentProfiles.md#hosted).
product: Project name, domain, license, hosted pricing and desktop platforms after Linux; the owner decides.
```
