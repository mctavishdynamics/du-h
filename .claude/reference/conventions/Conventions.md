# Phases

## Description

The delivery phases that tag requirements, so that a requirement of a later phase is never read as an obligation of the first release.

## V 1

v1

## Team Sharing

team-sharing

## Managed Hosting

managed-hosting

## Deferred

deferred

## Meaning

```
v1: The first release. A private vault of one owner on several personal devices, self-hosted or run by an operator for that owner, with explicit transfers, standalone recovery and the optional headless client.
teamSharing: A later phase that adds named people with read, contribute and manage grants in shared folders, each a vault of its own.
managedHosting: A later phase that sells the service as a managed offer, with account lifecycle, customer-controlled backup and access, and exit. A deployment has it only when its configuration names several accounts.
deferred: Outside every planned phase. It is built only when a measured workload justifies its operational cost.
```

## Rules

- A declaration without a phase property belongs to v1.
- A declaration whose phase property names a later phase states the requirements of that phase. They are not obligations of v1.
- A rule that starts with the words In the team-sharing phase, or In the managed-hosting phase, belongs to that phase alone.
- v1 keeps each boundary that a later phase needs and that a v1 declaration names, such as opaque scope identifiers and capability fields in grants, so that the later phase needs no format change.
- The team-sharing and the managed-hosting phase are built. What is deferred is not. That a phase is built says nothing about whether an offer is sold, which the owner decides.
- A review or a test of v1 ignores the requirements of later phases and of deferred work.

# Requirement Levels

## Description

The levels that say how firm a statement is, so that a benchmark setting never becomes an invariant by accident.

## Required

required

## Starting Default

starting default

## Author Default

author default

## Qualification

open qualification

## Measured Evidence

measured evidence

## Meaning

```
required: Behaviour that must survive every change of the implementation, such as encryption before upload, restart-safe transfers, verified downloads and standalone recovery.
startingDefault: A value or an approach that the architecture brief proposes. The implementation uses it unless a benchmark or a review justifies a documented change.
authorDefault: A value or a behaviour that this specification chose where the brief was silent. It can change like a starting default.
qualification: A decision that stays open until named evidence exists. The implementation keeps the choice behind a boundary that can be replaced, and no data that people cannot replace depends on it before it is decided.
measuredEvidence: A result of an earlier experiment, with its conditions. It informs a decision and guarantees nothing.
```

## Rules

- A statement without a level is required.
- An anchor whose level property names a level gives all its values that level, unless one of them says otherwise.
- Passing a design review or compiling a program never counts as qualification evidence.
