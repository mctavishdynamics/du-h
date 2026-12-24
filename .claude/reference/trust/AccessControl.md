# Access Control

## Description

How people and devices authenticate to the service and how each operation is authorized. Authentication identifies an account; it never unlocks a vault.

## Accounts

- Sign-in goes through an OpenID Connect identity provider that the deployment configures. v1 has no built-in password accounts.
- An account is the issuer of the provider with the subject of its token, so that two providers keep their accounts apart.
- A self-hosted deployment has one owner account and no administrator role. Who runs the server works on the server itself. Where the configuration names no owner, the first account that creates a vault is the owner, and no other account can create one.
- In the managed-hosting phase, a deployment can take several accounts, when its configuration says so. Each comes by an invitation and has the lifecycle of [AccountLifecycle](./AccountLifecycle.md#account-lifecycle). An account without an invitation creates nothing there and is refused with accountDenied.

## Administrators

- In the managed-hosting phase, the administrator role opens the [OwnerConsole](../interface/OwnerConsole.md#owner-console). An account gets it from the configuration or from a command on the server, and from nothing else: not by being the first account, not from another administrator, and not from the identity provider.
- The role gives no capability in a vault, no grant and no reading of a catalog, a revision or an object. Every operation on a vault asks for the same account, device and grant as before. An administrator who has files needs an account with storage, as everybody does.
- The service looks the role up for each request of the console. One that the command withdrew ends with the next request, also in a session that is open. One from the configuration ends with the restart that reads it.
- The command refuses to withdraw the last role that is left, unless the operator says that this is meant. Whoever has the server can give the role again.
- A request of the console from the browser carries the CSRF proof of its session, as every request with the cookie does. The cookie never comes with a request of another site.
- Each change by an administrator is written to the audit record in the same transaction, with its time, the account that did it, what it did and to which account or invitation. Nothing changes or deletes an entry.

## Tokens

- The service reads the addresses and the signing keys of the provider from its discovery document. An address of the keys that the deployment configures replaces the one it reads.
- It fetches the keys again when a token names a key that it does not know, at most once in 30 seconds.
- It accepts a token only when its signature, its issuer, its audience and its expiry verify. The audience is the client that asks: the audience of the desktop that the deployment configures, or the client identifier of the web client.
- It judges the expiry of an account session at the time that the request arrived, so that a slow upload does not end a session in the middle. The body may delay that judgement by at most an hour.
- A request carries the account session as the bearer token of the desktop, or as the cookie of sessions with the CSRF proof of that session.
- A provider that does not answer, or whose keys cannot be read, makes the service answer identityProviderUnavailable, with a retry-after time. When the provider publishes no key for a token, the service answers unauthorized.

## Sessions

### Desktop

- The desktop signs in through the system browser with PKCE and a loopback redirect. It learns the issuer, the audience and its own client identifier from the sign-in configuration of the service.
- Refresh tokens rotate on use, and the desktop keeps the new refresh token of each answer.

### Web

- The browser carries its session in a cookie that is HttpOnly and SameSite=Strict, and Secure where the public address of the service is an https address. The service sets the cookie for the absolute lifetime, and the database keeps only a digest of the session.
- A session ends after the idle time of webIdleHours without a request, or at the absolute time of webAbsoluteDays after it started, whichever comes first. The time of the last request is kept to the minute.
- The page reads the CSRF proof of its session from the service, and sends it with every request that carries the cookie. The answer also gives the number of vaults that the account has, so that a first launch can suggest whether to create a vault or to join one. The answer is never cached, and the proof is derived from the session and reveals nothing of it.

### Keys

The service asks the identity provider for its signing keys again every ten minutes, so that a key it took back stops counting. While the provider does not answer, the known keys last a day.

### Web Idle Hours

8

### Web Absolute Days

30

### Desktop Refresh Days

90

## Web Sign In

- The page reads the sign-in configuration of the service before it signs in: the protocol versions, the issuer, the audience, the desktop client identifier when the deployment has one, and whether the service delivers the web client. The answer holds no secret.
- The service runs the authorization code flow with PKCE itself. It sends the browser to the authorization address of the provider with the state, the nonce and the challenge of the proof key, and asks for the scopes that the deployment configures, which are openid when it names none.
- The service sets a cookie that ties the sign-in to the browser that started it. The cookie is HttpOnly and SameSite=Lax, because it returns with the redirect of the provider. The service keeps a digest of the state with the verifier of the proof key and the nonce, and uses each sign-in once. A pending sign-in ends after 10 minutes, and at most a thousand wait at a time.
- The browser that returns must carry the same state in its cookie, so that another browser cannot complete the sign-in. The identity token must answer the nonce of the sign-in, so that a token of another sign-in cannot become a session.
- The exchange of the code verifies the identity token for the client identifier of the web client, and the client secret is optional.
- A sign-in that does not complete starts no session, and returns the browser to the application page, which says that it did not complete.

## Rules

- Every network path uses TLS, except one on the loopback interface.
- Every operation checks vault, scope, action, device, version and object as [CapabilityMatrix](./CapabilityMatrix.md#capability-matrix) allows; anything else is denied.
- A vault belongs to the account that created it, so a request for a vault of another account answers not found.
- In the team-sharing phase, the members of a shared vault of [TeamSharing](../sharing/TeamSharing.md#team-sharing) are the one exception. An invitation of the owner allows an account there and nowhere else.
- A request that acts for a device names the device. The service verifies its signature with the signing keys of the grants that the device holds over the vault scope at the latest accepted revision and the current time, with the capabilities that the operation needs. A device that holds no such grant is refused with grantDenied, except the new device of a pairing request, which signs with the key that the request names, and a revoked device, which may read the history up to its own revocation as [Revocation](../keys/Revocation.md#revocation) states.
- Each request that a device signs records the time the service last saw that device, for the device list.
- The desktop uses encrypted connections only for the service and the identity provider, except to an address of the same computer. Its sign-out also ends the refresh token at the provider, and says so when the provider did not confirm.
- A computer with a vault never takes the account session of another service.
- The account session alone, without a device, is enough to read and change the account itself, to accept an invitation, and to take the ciphertext of the own vaults as [AccountLifecycle.dataExport](./AccountLifecycle.md#data-export) states.
- Sign-out ends the session on the service; removing a device revokes its grant as well.
- The local interface of the desktop daemon is authenticated; no other user's process can use it.
- An account reset, an identity-provider change or an action of the operator never yields keys, grants or device enrolment.

## Level

The session lifetimes are author defaults.

## Phases

Several accounts, the account lifecycle and the administrator role belong to managed-hosting.
