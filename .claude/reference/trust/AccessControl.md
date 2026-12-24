# Access Control

## Description

How people and devices authenticate to the service and how each operation is authorized. Authentication identifies an account; it never unlocks a vault.

## Accounts

- Sign-in goes through an OpenID Connect identity provider that the deployment configures. v1 has no built-in password accounts.
- A self-hosted deployment has one owner account and no administrator role. Who runs the server works on the server itself. Where the configuration names no owner, the first account that creates a vault is the owner, and no other account can create one.
- In the managed-hosting phase, accounts gain a full lifecycle: invitation, suspension, closure and data export, and an administrator role opens the [OwnerConsole](../interface/OwnerConsole.md#owner-console).

## Sessions

```
desktop: The desktop signs in through the system browser with PKCE and a loopback redirect. Refresh tokens rotate on use.
web: Secure, HttpOnly, SameSite=Strict session cookies with CSRF protection on every state-changing request. The service runs the authorization code flow with PKCE itself and binds it to the browser that started it; its database keeps only a digest of each session.
keys: The service asks the identity provider for its signing keys again every ten minutes, so that a key it took back stops counting. While the provider does not answer, the known keys last a day.
webIdleHours: 8
webAbsoluteDays: 30
desktopRefreshDays: 90
```

## Rules

- Every network path uses TLS.
- Every operation checks vault, scope, action, device, version and object as [CapabilityMatrix](./CapabilityMatrix.md#capability-matrix) allows; anything else is denied.
- The desktop uses encrypted connections only for the service and the identity provider, except to an address of the same computer. Its sign-out also ends the refresh token at the provider, and says so when the provider did not confirm.
- A computer with a vault never takes the account session of another service.
- Sign-out ends the session on the service; removing a device revokes its grant as well.
- The local interface of the desktop daemon is authenticated; no other user's process can use it.
- An account reset, an identity-provider change or an action of the operator never yields keys, grants or device enrolment.

## Level

The session lifetimes are author defaults.

## Phases

The account lifecycle and the administrator role belong to managed-hosting.
