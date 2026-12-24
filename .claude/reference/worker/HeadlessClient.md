# Headless Client

## Description

An optional enrolled device that runs unattended on a machine the owner controls, doing media, index and verification work while laptops are off. Nothing ever requires it.

## Installation

- The command-line client, whose daemon is started with the option to take jobs while it is idle. The guide has a service file for it.
- It runs under an operating-system account of its own with its own protected state, and only makes outbound connections to the service.
- There is a container profile for it as well, apart from the one of the
- service: another project with an image, a network and a state volume
- of its own, and nothing of the service in it. The container runs without privileges under a user of its own, with a root that it cannot write, limits for memory, processor, programs and logs, and no open port.
- In the container each decoder still runs in a sandbox of its own without a network. The profile allows the system calls that make this sandbox and no more than the container default otherwise. Where a sandbox cannot have its own view of the running programs, it has none, and never that of the container. Where no sandbox can be made at all, the worker makes no previews and says so in its log.
- A worker in a container waits after a restart until it is unlocked, like every worker.

## Enrolment

- It generates its identity locally and asks to be paired like every device; an owner device completes [DevicePairing](../keys/DevicePairing.md#device-pairing) and names it.
- Its grant under [Grants](../keys/Grants.md#grants) holds read for the vault, and derive or verify. It never holds contribute, manage, sharing, enrolment, the recovery identity or recovery export.
- Before approval the owner device shows that it can read the vault in full. The guide warns that a machine run by a hosted operator or another party changes the confidentiality guarantee.
- A hosted operator cannot enrol a worker for itself.

## Operation

- It works on [ProcessingJobs](../media/ProcessingJobs.md#processing-jobs) while it is idle and unlocked.
- The devices view lists it like a device, with what it may do, such as making previews, and its last-seen time, and removes it in the same way.
- Revocation follows [Revocation](../keys/Revocation.md#revocation); it also fences its stale results and asks it to clean its cache.

## Orders

- An owner device orders a worker to run, to pause or to drain. A pause stops the job in hand within seconds and gives it back, which costs the job no try. A drain lets the job in hand end. In both the worker takes no other job until it is ordered to run.
- An order also holds the limits of the worker, which stay until another order changes them: the kinds of work that it takes, out of previews, video and search index; the processor cores and the memory of a decoder; the disk of one job; and the hours of its own day in which it takes jobs. Limits can be given with the approval of a worker, and then it has them before its first job.
- A worker takes no job before it asked for its order once after each start.
- An order is encrypted for the vault, signed by the owner device and numbered. The worker follows it only when the signer may manage the vault in the history that it verified, when it names this worker, and when its number is above that of the last order that it followed, which it keeps on its disk. The service sees for which worker an order is, who signed it and when, and not what it says.
- Orders are a convenience and no protection. A service that holds one back leaves the worker with the order before, and the devices view then says that the last one is not confirmed. Against a worker that the owner no longer trusts only [Revocation](../keys/Revocation.md#revocation) helps.

## Report

- The worker reports to the owner devices what it does: working, idle, paused, drained or outside its hours; the kind of the job in hand; the jobs done and failed of each kind since it started; what it keeps on its disk and what is free; its load and memory; and the number of the order that it follows.
- A report is encrypted for the vault, signed by the worker and of one size. It holds no name of a file and nothing that identifies a version.

## Scope

- A worker reads the whole vault that it is a member of, since a vault has one scope in archive format 1. A worker for a part of the files is a member of a shared vault that holds that part, and of no other.

## Rules

- Upload, download, sharing, publication and recovery never depend on a worker being present, slow or revoked.
