# First Launch

## Description

The guided flow from a fresh install to a vault whose recovery is verified, or to a device paired into an existing vault.

## Entry

The client has no enrolled vault, or the owner adds one.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Steps

- The owner enters the address of a self-hosted or hosted service; the client shows its certificate status and protocol version.
- Sign in through the identity provider, in the system browser on the desktop.
- The first page says in one sentence what the product is. Every page of the flow shows the product and the server that it speaks to.
- The owner chooses to create a vault or to join an existing one. The suggested choice is to create while the account has no vault, and to join when it has one. The sign-in comes before that choice.
- A service with several accounts asks an account without storage for the code of its invitation, as [AccountLifecycle.invitation](../trust/AccountLifecycle.md#invitation) describes. Joining a shared folder needs none. A customer can name a storage of its own before the vault is created, or later in the settings.
- Creating asks for the name of the vault and proposes one.
- What the operator sees: one screen that summarizes [ObservableMetadata](../trust/ObservableMetadata.md#observable-metadata) in plain words, including that sizes, timing and network addresses are visible and names and content are not.
- Create follows [VaultCreation](../keys/VaultCreation.md#vault-creation). Join follows [DevicePairing](../keys/DevicePairing.md#device-pairing) and shows the fingerprint large, in groups, with the instruction to type it on an owner device, and a control that copies it.
- Recovery kit: explains in plain words that no operator or support can restore data without the kit or an enrolled device, exports the [RecoveryKit](../keys/RecoveryKit.md#recovery-kit), asks to reopen it from where it was saved, and recommends a second copy elsewhere.
- The deployment: before a vault is created, the client shows the profiles of [DeploymentProfiles.choice](../deployment/DeploymentProfiles.md#choice) that fit, what the chosen one guarantees and what recovery depends on. Creating goes on only after the owner agrees. The browser shows it on the screen of what the operator sees, the desktop in the form of the new vault.
- Independent access: once the vault exists, the owner can give a desktop the read path and run the first check.
- The owner chooses the lock policy.
- A browser that joins says how it wants to: kept in this browser, which asks for full access, or only until the tab closes, which never does. A desktop that joins asks for full access.
- Somebody who has only the kit finds a page for that in the setup and where the passphrase is forgotten. It checks the chosen kit in the browser, names its vault and shows the exact command of the recovery reader and its download. It sends nothing of the kit. On the desktop that page restores the files itself or brings the vault into a new one, before any sign-in, as [SettingsView](./SettingsView.md#settings-view) describes.

## Behaviour

- The owner can leave after the vault exists; the recovery marker then stays until the kit is verified.
- On the desktop the vault is not said to be ready before the owner opened the saved kit again and it restored a test file. A kit that does not pass says why in the same dialog, which stays for another try. While the first revision is not in the storage yet, the client says so and asks for the kit once it is.
- A computer that an owner device removed says so on its first page: its keys and cached data are deleted, and downloaded files stay.
- Each step can go back except key generation, which is shown as done.
- A step that fails shows its error in place and keeps what was done.

## States

```
loading: Each step shows its own progress line.
offline: The flow cannot start; it says the server is unreachable and retries on request.
denied: Sign-in refused or no permission to create a vault, with the reason from the service.
failed: Bootstrap write or reader round trip failed, with retry; recovery is not marked ready.
```
