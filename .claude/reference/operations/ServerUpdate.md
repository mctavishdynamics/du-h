# Server Update

## Description

How the task `cargo xtask deploy <server>:<folder>` builds the committed version of the service and updates a server of the self-hosted deployment over ssh, with a return to the version before when the new one does not become healthy.

## Target

- The task updates a server that runs the deployment of [Installation.besideAnotherProxy](./Installation.md#beside-another-proxy). It names the server and a folder on the server, separated by a colon, such as `me@example.org:drive`. A name without a colon, or with an empty server or an empty folder, fails with an error that gives that form.
- The server part is a destination of ssh, and the task never lets ssh read it as an option of ssh: a server that begins with a hyphen is refused.
- The task asks nothing on the terminal: it makes every ssh connection so that a server which would want a password, a passphrase or a confirmation of its host key fails the task.

## Version

- A server runs a commit, never a change that nobody committed: the task fails when the working tree holds any change or untracked file, and says that the version of a server is a commit.
- The version is the commit that is checked out, named by the first 12 characters of its identifier.

## Checks

- Before the build, the task asks the server whether the folder holds the settings of the deployment and the configuration of [ServiceConfiguration](./ServiceConfiguration.md#service-configuration), and whether Docker Compose answers there. A server that does not answer, or a folder that is not a deployment, fails and names the target.

## Images

- The task builds the two images of the version: the image of the service, and the image of the container of the backups of [DatabaseOperations](./DatabaseOperations.md#database-operations). Each image is named by the version.
- It asks the server which image it holds under that name, and sends the image over ssh only when the server holds another one. The server needs no registry and no source.
- It names each image as it builds it and as it sends it, and names the target before it updates it. A build or a check that fails leaves the server as it was.

## Update

- The task writes the Compose description of the deployment and the restore program in a new folder on the server, then runs the update there. The update keeps every file that it replaces until it ends.
- The settings of the deployment, the configuration of [ServiceConfiguration](./ServiceConfiguration.md#service-configuration), the sign-in provider and the secrets stay as the operator wrote them.
- The update fails when the settings of the deployment name no version. Otherwise it writes the new version there, starts the parts, removes the containers of parts that the deployment no longer describes, and waits until each part is healthy, or running where it has no health check. It waits for every part apart from the container of the backups, and for no more than 150 seconds.
- When a part does not become healthy in that time, the update shows the last lines of the log of the service, puts back the files and the version that it replaced, starts them again, and reports a failure.
- When the update replaced no file, there is nothing to put back: a first update that fails leaves the files that it wrote and reports a failure.
- After an update that succeeds, the images of the versions before the one that it replaced are removed, and the images of the new version and of the version before stay, so that the operator can return to that version by hand. Images of other names, and tags that are not the identifier of a commit, are not touched.
- The update ends with the state of each part of the deployment. The task then names the version that runs on the server.
