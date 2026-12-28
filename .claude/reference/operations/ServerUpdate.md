# Server Update

## Description

How the task `cargo xtask deploy <server>:<folder>` brings the committed version of the service to a server of the self-hosted deployment over ssh, with a return to the version before when the new one does not become healthy.

## Target

- The task updates a server that runs the deployment of [Installation.besideAnotherProxy](./Installation.md#beside-another-proxy). It names the server and a folder on the server, separated by a colon, such as `me@example.org:drive`. A name without a colon, or with an empty server or an empty folder, fails with an error that gives that form.
- The server part is a destination of ssh, and the task never lets ssh read it as an option of ssh: a server that begins with a hyphen is refused.
- The task asks nothing on the terminal: it makes every ssh connection so that a server which would want a password, a passphrase or a confirmation of its host key fails the task.

## Version

- A server runs a commit, never a change that nobody committed: the task takes the images of the commit, or builds them from its files, and says that changes that are not committed stay out.
- The version is the commit that is checked out, named by the first 12 characters of its identifier.

## Checks

- Before the build, the task asks the server whether the folder holds the settings of the deployment and the configuration of [ServiceConfiguration](./ServiceConfiguration.md#service-configuration), and whether Docker Compose answers there. A server that does not answer, or a folder that is not a deployment, fails and names the target.
- The task tells when the checks of the commit did not pass, or when it could not ask. That is a warning and stops nothing.
- The task tries a version that it builds on this computer before it sends it: a first installation, the update from the version before, files through the proxy, and the way back from an update that fails. In an emergency the operator can leave this out.

## Images

- A version has the image of the service and the image of the container of the backups of [DatabaseOperations](./DatabaseOperations.md#database-operations). A server that has switched on [ServerConversion](../media/ServerConversion.md#server-conversion) also takes the image of the converter, and one that has switched on [RemoteDownload](../transfer/RemoteDownload.md#remote-download) that of the fetcher. Each image is named by the version.
- The server pulls the images that [PublishedVersions](./PublishedVersions.md#published-versions) describes. They passed every check and the trial of the update, so the task neither builds nor tries them again, unless the operator asks for that.
- When the server cannot pull them, the task says so, builds them on this computer under the same names, and tries them. It then asks the server which image it holds under each name, and sends the image over ssh only when the server holds another one. The server needs no source.
- It names each image as it pulls, builds or sends it, and names the target before it updates it. A build or a check that fails leaves the server as it was.

## Update

- The task writes the Compose description of the deployment and the programs for a restore and an upgrade of the database in a new folder on the server, then runs the update there. The update keeps every file that it replaces until it ends.
- One update runs at a time. It goes on to its end or its way back when the connection ends.
- Before it stops anything, the update asks whether the version before can use the database afterwards, as [DatabaseOperations.migrations](./DatabaseOperations.md#migrations) states, and whether the version brings another major version of PostgreSQL. Either needs a clear yes of the operator, and without it nothing changes.
- The settings of the deployment, the configuration of [ServiceConfiguration](./ServiceConfiguration.md#service-configuration), the sign-in provider and the secrets stay as the operator wrote them.
- The update fails when the settings of the deployment name no version. It writes the new version there, starts the parts, removes the containers of parts that the deployment no longer describes, and waits until each part is healthy, or running where it has no health check. It waits for every part apart from the container of the backups, and for no more than 150 seconds.
- When a part does not become healthy in that time, the update shows the last lines of the log of the service, puts back the files and the version that it replaced, starts them again, and reports a failure. When neither version runs, it says that the drive is down and what to try next.
- A first installation that fails has no version to go back to. The update says so, stops everything, and leaves the files that it wrote for the next attempt.
- A new server can be prepared: it gets the images and files, and nothing starts, so that a lost database can be restored first.
- After an update that succeeds, the images of the versions before the one that it replaced are removed, and the images of the new version and of the version before stay, so that the operator can return to that version by hand. Images of other names, and tags that are not the identifier of a commit, are not touched.
- The update ends with the state of each part of the deployment. The task then names the version that runs on the server, and tells when the backups have no good state.
