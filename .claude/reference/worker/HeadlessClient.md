# Headless Client

## Description

An optional enrolled device that runs unattended on a machine the owner controls, doing media, index and verification work while laptops are off. Nothing ever requires it.

## Installation

- The command-line client, whose daemon is started with the option to take jobs while it is idle. The guide has a service file for it.
- It runs under an operating-system account of its own with its own protected state, and only makes outbound connections to the service.

## Enrolment

- It generates its identity locally and asks to be paired like every device; an owner device completes [DevicePairing](../keys/DevicePairing.md#device-pairing) and names it.
- Its grant under [Grants](../keys/Grants.md#grants) holds read for the vault, and derive or verify. It never holds contribute, manage, sharing, enrolment, the recovery identity or recovery export.
- Before approval the owner device shows that it can read the vault in full. The guide warns that a machine run by a hosted operator or another party changes the confidentiality guarantee.
- A hosted operator cannot enrol a worker for itself.

## Operation

- It works on [ProcessingJobs](../media/ProcessingJobs.md#processing-jobs) while it is idle and unlocked.
- The devices view lists it like a device, with what it may do, such as making previews, and its last-seen time, and removes it in the same way.
- V1 has no pause, no drain and no display of the jobs, cache use or resource pressure of a worker.
- Revocation follows [Revocation](../keys/Revocation.md#revocation); it also fences its stale results and asks it to clean its cache.

## Later

### Phase

deferred

### Rules

- Invitations with folder scopes, job types, resource budgets and an availability schedule.
- Completed and failed jobs, cache use and resource pressure in the devices view, with pause and drain.
- A container profile, kept apart from the service deployment and its secrets.

## Rules

- Upload, download, sharing, publication and recovery never depend on a worker being present, slow or revoked.
