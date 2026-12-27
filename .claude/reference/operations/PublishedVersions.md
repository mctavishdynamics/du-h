# Published Versions

## Description

What GitHub builds and publishes for each push to the main branch, so that a server pulls its images and a person downloads the desktop app, without the source or a compiler.

## Rules

- A version is published only when the checks of its commit passed. When one check, one image or the package of one system fails, nothing of that version is published.
- The conformance of every reader with every version of the archive format takes about an hour. It runs for a tagged release and not for each push, so a published version of the main branch did not wait for it.
- The version is `0.1` with the number of commits behind it, so a later push has a higher one.
- A published version is never replaced by another one of the same name. Only the name `latest` moves.

## Images

- The images of the service, of the backups, of the converter of [ServerConversion](../media/ServerConversion.md#server-conversion) and of the fetcher of a [RemoteDownload](../transfer/RemoteDownload.md#remote-download) go to the registry of GitHub. Each is named by the first 12 characters of the identifier of its commit, by its version, and by `latest`.
- They are the images that the checks tried, and not a second build of them. The trial updates the version that was published before.
- They hold no key, no secret and no setting of a deployment.

## Desktop

- A release holds one package for Linux on x86-64, one for Windows on x86-64 and one for macOS on Apple processors, with their checksums.
- Each package holds the command with its daemon, the window, the [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader), the licences of the libraries and how to install it. The package for Linux has a program that installs it at the places of [DesktopInstall](./DesktopInstall.md#desktop-install) without the rights of an administrator.
- Before a package counts, it is unpacked away from the source on the system that it is for. Its programs must answer, its daemon must run, and its window must stay open.
- The release says which systems of [DesktopPlatforms](../desktop/DesktopPlatforms.md#desktop-platforms) are little tried, and that the packages for Windows and macOS have no signature.
