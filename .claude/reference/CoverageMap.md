# Coverage Map

## Description

The map from each section of the architecture brief of revision 2, 21 December 2026, to the declarations that own its requirements.

## Sections

```
productDecision: [Drive](./Drive.md#drive), [RecoveryDrill](./qualification/RecoveryDrill.md#recovery-drill), [RequirementLevels](./conventions/Conventions.md#requirement-levels), [Phases](./conventions/Conventions.md#phases).
trustBoundary: [ThreatModel](./trust/ThreatModel.md#threat-model), [ObservableMetadata](./trust/ObservableMetadata.md#observable-metadata), [CapabilityMatrix](./trust/CapabilityMatrix.md#capability-matrix), [EndpointTrust](./trust/EndpointTrust.md#endpoint-trust), [AccessControl](./trust/AccessControl.md#access-control).
keysAndSharing: [KeyRoles](./keys/KeyRoles.md#key-roles), [RecoveryKit](./keys/RecoveryKit.md#recovery-kit), [VaultCreation](./keys/VaultCreation.md#vault-creation), [DevicePairing](./keys/DevicePairing.md#device-pairing), [LockAndUnlock](./keys/LockAndUnlock.md#lock-and-unlock), [Revocation](./keys/Revocation.md#revocation), [DeviceLoss](./keys/DeviceLoss.md#device-loss), [RecoveryKeyRotation](./keys/RecoveryKeyRotation.md#recovery-key-rotation), [TeamSharing](./sharing/TeamSharing.md#team-sharing).
formatAndHistory: [ArchiveFormat](./archive/ArchiveFormat.md#archive-format), [FormatQualification](./archive/FormatQualification.md#format-qualification), [SparseReads](./archive/SparseReads.md#sparse-reads), [Publication](./publication/Publication.md#publication), [HistoryVerification](./publication/HistoryVerification.md#history-verification), [HistoryContinuation](./publication/HistoryContinuation.md#history-continuation), [FreshnessWitness](./publication/FreshnessWitness.md#freshness-witness).
transfers: [TransferRoutes](./transfer/TransferRoutes.md#transfer-routes), [DirectTransfers](./transfer/DirectTransfers.md#direct-transfers), [UploadContract](./transfer/UploadContract.md#upload-contract), [DownloadContract](./transfer/DownloadContract.md#download-contract), [TransferScheduling](./transfer/TransferScheduling.md#transfer-scheduling), [TransferStates](./transfer/TransferStates.md#transfer-states), [TransferDefaults](./transfer/TransferDefaults.md#transfer-defaults).
recovery: [RecoveryReader](./recovery/RecoveryReader.md#recovery-reader), [ReaderConformance](./recovery/ReaderConformance.md#reader-conformance), [DeploymentProfiles](./deployment/DeploymentProfiles.md#deployment-profiles), [EvidenceStatus](./evidence/EvidenceStatus.md#evidence-status), [RestoreNames](./names/RestoreNames.md#restore-names), [RecoveredImport](./recovery/RecoveredImport.md#recovered-import), [RecoveredRestore](./recovery/RecoveredRestore.md#recovered-restore).
headlessClient: [HeadlessClient](./worker/HeadlessClient.md#headless-client), [ProcessingJobs](./media/ProcessingJobs.md#processing-jobs).
mediaAndInterfaces: [ImagePreviews](./media/ImagePreviews.md#image-previews), [VideoPlayback](./media/VideoPlayback.md#video-playback), [LocalSearch](./media/LocalSearch.md#local-search), [DesktopApp](./desktop/DesktopApp.md#desktop-app), [WebApp](./web/WebApp.md#web-app), [BrowserLimits](./web/BrowserLimits.md#browser-limits), [CatalogMutation](./catalog/CatalogMutation.md#catalog-mutation), [Trash](./catalog/Trash.md#trash), [NodeNames](./names/NodeNames.md#node-names).
storageAndOperations: [StorageTargets](./storage/StorageTargets.md#storage-targets), [Placement](./storage/Placement.md#placement), [HetznerLimits](./storage/HetznerLimits.md#hetzner-limits), [Replication](./storage/Replication.md#replication), [GarbageCollection](./storage/GarbageCollection.md#garbage-collection), [VersionLimit](./storage/VersionLimit.md#version-limit), [OwnerConsole](./interface/OwnerConsole.md#owner-console), [Installation](./operations/Installation.md#installation), [Observability](./operations/Observability.md#observability), [DatabaseOperations](./operations/DatabaseOperations.md#database-operations), [Upgrades](./operations/Upgrades.md#upgrades), [Migration](./operations/Migration.md#migration), [RouteEvaluation](./operations/RouteEvaluation.md#route-evaluation).
designStudy: [DesignStudyEvidence](./qualification/DesignStudyEvidence.md#design-study-evidence).
deliveryAndAcceptance: [DeliveryPlan](./qualification/DeliveryPlan.md#delivery-plan), [AcceptanceSuite](./qualification/AcceptanceSuite.md#acceptance-suite), [FaultMatrix](./qualification/FaultMatrix.md#fault-matrix), [BenchmarkProtocol](./qualification/BenchmarkProtocol.md#benchmark-protocol), [ProviderContractTests](./qualification/ProviderContractTests.md#provider-contract-tests), [QualityTargets](./qualification/QualityTargets.md#quality-targets), [OpenDecisions](./qualification/OpenDecisions.md#open-decisions).
```

## Acceptance

Each of R01 to R18 in [AcceptanceSuite](./qualification/AcceptanceSuite.md#acceptance-suite) names its owning declarations. The six challenge scenarios are specification tests in the tests folder.
