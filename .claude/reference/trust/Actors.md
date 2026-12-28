# Actors

## Description

The people, devices and services that act on a vault, each named by the authority that defines it.

## Account Owner

The person whose account holds the vault at the service. The account authenticates sessions, quotas and devices that ask to enrol. It never grants decryption.

## Vault Authority

The owner signing authority of one vault. Its secret key exists only on owner devices. It signs device grants, revocations, the recovery recipient and successor signing keys. A storage root is signed by the device that signs its revision, which must hold the manage capability. In v1 the account owner is the only vault authority.

## Owner Device

An enrolled device whose grant gives the manage capability over the whole vault and a wrapped copy of the owner signing secret.

## Enrolled Device

A desktop daemon, a browser device or a headless client with its own locally generated identity and a grant signed by the vault authority for a scope and a set of capabilities.

## Contributor

In the team-sharing phase, another person whose device holds a contribute grant in a shared vault of the owner.

## Viewer

In the team-sharing phase, another person whose device holds a read grant in a shared vault of the owner.

## Manager

In the team-sharing phase, another person whose devices the owner made owner devices of one shared vault. They hold the signing key of that vault and of no other.

## Operator

Whoever runs the service, its PostgreSQL database and its storage credentials. It may be the owner, as in a self-hosted deployment, or a separate company. It can be honest, curious, compromised or gone.

## Storage Custodian

Whoever controls a storage target, such as an S3-compatible provider, the owner of a bucket or the administrator of a server disk.

## Headless Worker

An enrolled device that runs unattended on a machine that the owner controls, with a narrow grant for media, index or verification work.

## Converter

A program beside the service that converts one video or song at a time while a person plays it. It acts only with the permission of that person, and whoever runs the server can see what it sees.

## Recovery Holder

Whoever holds a recovery key file of the vault. With read access to the archive this person can read every recoverable version.
