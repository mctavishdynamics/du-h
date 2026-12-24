# Headless Client

## Description

An optional enrolled device that runs unattended on a machine the owner controls, doing media, index and verification work while laptops are off. Nothing ever requires it.

## Installation

- A native executable, and an optional container profile for self-hosting, kept apart from the service deployment and its secrets.
- It runs under a dedicated operating-system account with its own protected state, an outbound connection to the service and a bounded encrypted scratch space.

## Enrolment

- It generates its identity locally and shows a short-lived invitation; an owner device completes [DevicePairing](../keys/DevicePairing.md#device-pairing), names it and selects vaults or folders, job types, resource budgets and an availability schedule.
- Its grant under [Grants](../keys/Grants.md#grants) holds read for its scope and derive or verify as chosen. It never holds contribute, manage, sharing, enrolment, the recovery identity or recovery export.
- Before approval the owner device shows the scope it can read in full, and warns that a machine run by the hosted operator or another party changes the confidentiality guarantee.
- A hosted operator cannot enrol a worker for itself.

## Operation

- It works on [ProcessingJobs](../media/ProcessingJobs.md#processing-jobs) within its budgets and schedule.
- The devices view shows a worker like any device and can remove it. V1 has no pause, no drain and no display of its jobs, cache use or resource pressure.
- Revocation follows [Revocation](../keys/Revocation.md#revocation); it also fences its stale results and asks it to clean its cache.

## Rules

- Upload, download, sharing, publication and recovery never depend on a worker being present, slow or revoked.
