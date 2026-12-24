# Access Control

## Description

How people and devices authenticate to the service and how each operation is authorized. Authentication identifies an account; it never unlocks a vault.

## Accounts

- Sign-in goes through an OpenID Connect identity provider that the deployment configures. v1 has no built-in password accounts.
- An account is the issuer of the provider with the subject of its token, so that two providers keep their accounts apart.
- A self-hosted deployment has one owner account and an administrator role for infrastructure, which may belong to the same person.
- In the managed-hosting phase, accounts gain a full lifecycle: invitation, suspension, closure and data export.

## Tokens

- The service reads the addresses and the signing keys of the provider from its discovery document. An address of the keys that the deployment configures replaces the one it reads.
- The service holds the keys and fetches them again when a token names a key that it does not know, at most once in 30 seconds.
- It accepts a token only when its signature, its issuer, its audience and its expiry verify. The audience is the client that asks: the audience of the desktop that the deployment configures, or the client identifier of the web client.
- It judges the expiry of an account session at the time that the request arrived, so that a slow upload does not end a session in the middle. The body may delay that judgement by at most an hour. A request that a device signed is refused when its body takes longer.
- A request carries the account session as the bearer token of the desktop, or as the cookie of sessions with the CSRF proof of that session.
- A provider that does not answer, or whose keys cannot be read, makes the service answer identityProviderUnavailable, with a retry-after time. When the provider publishes no key for a token, the service answers unauthorized, because no later attempt can accept that token.

## Sessions

### Desktop

- The desktop signs in through the system browser with PKCE and a loopback redirect on 127.0.0.1. It learns the issuer, the audience and its own client identifier from the sign-in configuration of the service.
- It asks the provider for the scopes openid and offline_access, so that it renews without the browser. Refresh tokens rotate on use, and the desktop keeps the new refresh token of each answer.
- The desktop keeps the token of the answer whose audience names the service, and renews it before it ends. A refresh token that the provider refuses ends the account session, and the client asks for a sign-in again. A provider that does not answer leaves the session to be renewed at a later attempt.
- The answer must carry the state of this sign-in. When it carries an identity token, the nonce of that token must answer the nonce of this sign-in, so that a code of another sign-in cannot become a session. An answer with another state is refused, and the sign-in keeps waiting.
- A sign-in that the browser does not finish within 10 minutes ends without a session.
- The desktop keeps the current token and the refresh token in files that the user of the computer alone can read. Neither is written to a log or put on a command line.

### Web

- The browser carries its session in a cookie that is HttpOnly and SameSite=Strict, and Secure where the public address of the service is an https address. The service sets the cookie for the absolute lifetime, and the database keeps only a digest of the session.
- A session ends after the idle time of webIdleHours without a request, or at the absolute time of webAbsoluteDays after it started, whichever comes first. Each request that carries the cookie moves the time the service last saw the session.
- The service runs the authorization code flow with PKCE itself and binds it to the browser that started it, as webSignIn states.
- The page reads the CSRF proof of its session from the service, and sends it with every request that carries the cookie. The answer also gives the number of vaults that the account has, so that a first launch can suggest whether to create a vault or to join one. The answer of the proof is never cached, and the proof is derived from the session and reveals nothing of it.

### Web Idle Hours

8

### Web Absolute Days

30

### Desktop Refresh Days

90

## Web Sign In

- The page reads the sign-in configuration of the service before it signs in: the protocol versions, the issuer, the audience, the desktop client identifier when the deployment has one, and whether the service delivers the web client. The answer holds no secret.
- A sign-in starts at the service. The service sends the browser to the authorization address of the provider with the state, the nonce and the challenge of the proof key, and asks for the scopes that the deployment configures, which are openid when it names none.
- The service sets a cookie that ties the sign-in to the browser that started it. The cookie is HttpOnly and SameSite=Lax, because it returns with the redirect of the provider. The service keeps a digest of the state with the verifier of the proof key and the nonce, and uses each sign-in once. A pending sign-in ends after 10 minutes.
- The browser that returns must carry the same state in its cookie, so that another browser cannot complete the sign-in. The identity token must answer the nonce of the sign-in, so that a token of another sign-in cannot become a session.
- The exchange of the code verifies the identity token for the client identifier of the web client, and the client secret is optional.
- A sign-in that does not complete starts no session, and returns the browser to the application page, which says that it did not complete.
- The service sets the session cookie when the sign-in completes, and removes the cookie of the sign-in.

## Rules

- Every network path uses TLS, except one on the loopback interface.
- Every operation checks vault, scope, action, device, version and object as [CapabilityMatrix](./CapabilityMatrix.md#capability-matrix) allows; anything else is denied.
- A vault belongs to the account that created it, so a request for a vault of another account answers not found.
- A request that acts for a device names the device. The service verifies its signature with the signing keys of the grants that the device holds over the vault scope at the latest accepted revision and the current time, with the capabilities that the operation needs. A device that holds no such grant is refused with grantDenied, except the new device of a pairing request, which signs its request and the read of its outcome with the key that the request names, and a revoked device, which may read the history up to its own revocation as [Revocation](../keys/Revocation.md#revocation) states.
- Each request that a device signs records the time the service last saw that device, for the device list.
- Sign-out ends the session. For a browser the service ends it. The desktop deletes its tokens and, where the provider publishes a revocation endpoint, has the provider revoke the refresh token. A provider that does not answer never makes a sign-out fail; the refresh token then stays valid at the provider until it ends. Removing a device revokes its grant as well.
- The local interface of the desktop daemon is authenticated; no other user's process can use it.
- An account reset, an identity-provider change or an administrator action never yields keys, grants or device enrolment.

## Level

The session lifetimes are author defaults.

## Phases

The account lifecycle belongs to managed-hosting.
