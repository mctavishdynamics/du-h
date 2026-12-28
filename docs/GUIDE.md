# The guide for the owner

The drive keeps your files on a server that cannot read them. Only your own devices hold the
keys. This guide says what to do at the start, once a year, and on a bad day.

Three things keep your files safe. Set them up on the first day:

1. **A tested recovery kit**, in two places, apart from your computers.
2. **A second device with full access**, so that one broken computer changes nothing.
3. **A second copy of the storage**, with another provider or on another disk.

Words that this guide uses:

| Word | What it is |
| --- | --- |
| Vault | All your files and folders, with their earlier versions |
| Recovery kit | One text file that opens the vault when all devices are gone |
| Full access | What your own devices have: they can also add and remove devices and delete forever |
| Limited access | For a device that others use too: it can read, add and change files |
| Unlock passphrase | Opens the vault on one device. The server never gets it |
| Account password | Signs you in at the sign-in page. It opens no file |

The examples use `https://drive.example.org` for the address of your drive. Commands that start
with `drive` need the desktop app on a Linux computer; the operator of the server finds its
installation in `deploy/README.md`.

macOS and Windows are not supported yet. `docs/PLATFORMS.md` says what is missing.

## First setup

1. Open the address of your drive in a browser, or open the desktop app, and sign in.
2. Create a vault. The app says where the server keeps the files and what that means when the
   server is gone. Agree to it to go on. Then choose an unlock passphrase with at least 10 characters.
3. Save the recovery kit. You can give it a passphrase of its own. Keep that apart from the
   kit: without it the kit is useless.
4. Choose the saved kit once more when the app asks. It restores a small test file with the
   kit alone. Until this worked, the app says that the kit is not tested.
5. Put the kit in two safe places, such as a printout in a drawer and a USB stick with somebody
   you trust. **Whoever has the kit can read your files.**
6. The page that saves the kit offers the recovery reader, `recovery-reader.zip`. Keep it with
   the kit. It works without the server.

## A second device

1. Open the drive on the other device, sign in, and choose to join the vault.
2. In a browser, choose **Keep it in this browser**.
3. The device shows a code. On your first device open **Devices** and type that code there. Type
   it from the screen of the new device, never from a message: the code proves that nobody put
   another key in between.
4. Leave **Full access** on for a device that is yours alone, and turn it off for one that others use
   too. A device that joined with limited access asks later, in **Devices**, with **Get full access**.

On the command line, the new computer asks like this:

```sh
drive sign-in --service https://drive.example.org
drive pair --service https://drive.example.org --label laptop
drive pair-wait
```

The first device lists the requests with `drive pairings` and approves this one with its code. It says
what the new one gets, and asks first. In a script, name it: `full`, or less, such as `read,contribute`:

```sh
drive approve REQUEST --code CODE --label laptop --capabilities full
```

A computer that joined with less asks for more with `drive full-access`.

A computer that is not yours joins with **Only until I close this tab**. Remove it in **Devices**
afterwards.

## Lock the vault with the screen

In the desktop app, turn on **Settings, Lock the vault when the screen of this computer locks**, or
run `drive screen-lock on`. It is off at first. While the screen is locked the transfers wait. When you
open the screen, the vault asks for the passphrase, or the keyring of your session unlocks it when you
turned that on. A vault that you locked by hand stays locked.

## Move your files in

In the browser and in the desktop app, drag files and folders into the list. For a whole disk or
another drive, use the command line. The first command only says what would happen:

```sh
drive import /mnt/old "/Old drive" --dry-run
drive import /mnt/old "/Old drive" --wait
drive compare /mnt/old "/Old drive" --full
```

`import` sends what is new or changed and deletes nothing. If it stops, or the old place changed,
run it again. `compare` reads both sides and names each difference. Keep the old place until
`compare` finds none and your storage has a second copy.

## The vault as a folder

On Linux any program can open and save the files of the vault:

```sh
drive mount ~/Vault
drive unmount
```

In the desktop app this is in **Settings**, **Files on this computer**. The folder must be empty or
new. It shows the vault while this computer is unlocked, disappears with a lock, and comes back after
the next unlock. Only your own user can look into it. It needs the program `fusermount3`, which most
distributions have in a package named `fuse3`.

- A file that you save there is uploaded about two seconds after the program closed it. **Transfers**
  and `drive jobs` show it. Until it is complete the only copy is on this computer, encrypted.
- `drive status` and the answer of `drive lock` say how many files still wait here. A lock or a crash
  does not lose them: they go on after the next unlock.
- A waiting file that you cancel is given up, together with what you saved in it.
- Without the server you see folders and names, but opening a file can fail, and nothing new can be
  made.
- A deleted file goes to the trash of the vault.
- If another device changed the same file meanwhile, both stay, one with a conflict name.
- Links, owners and modes are not stored. Do not keep a running database in the folder: its file is
  uploaded only when the program closes it.

## Keep a folder the same on two computers

```sh
drive sync add ~/Documents /Documents --ignore "*.log"
drive sync list
```

Do the same on the other computer. In the desktop app this is in **Settings**, **Synchronized
folders**. Both sides may hold files already: they are merged, and nothing is deleted by it. From then
on a change on one side goes to the other while this computer is unlocked.

- If both sides changed a file, both stay. The local one gets a conflict name.
- A file that you delete here goes to the trash of the vault. One that is deleted in the vault goes to
  the trash of your desktop, or to `.drive-removed` in the folder.
- If more than 100 files are deleted within an hour, or 10 and more that are over a quarter of all, it
  asks first. `drive sync approve FOLDER` deletes them, `drive sync keep FOLDER` brings them back.
- The folder holds a file `.drive-sync`. Without it, such as when a disk is not mounted, everything
  stops and nothing is deleted. If the folder is a new one on purpose, say `drive sync rejoin FOLDER`.
- `drive sync list` names what it leaves alone: links, special files, and names that the other side
  cannot hold.
- The files of the folder are not encrypted on this computer, also while it is locked.
- `drive sync remove FOLDER` ends it and leaves both sides as they are.

Synchronization is no backup: a change goes everywhere. Old versions stay in the vault.

## Watch the transfers in a terminal

`drive watch` shows each change of the drive on this computer as it happens, until you press Ctrl+C.
`drive --json watch` gives a script one event in a line.

## Check that your files are whole

**Verify now** in the details of a file reads it back from the storage and checks every byte. To do that for every
file that was not checked yet, open the top of your vault and press **Verify all unverified** under Actions. A line
at the top shows which file it reads and how far it is, with **Stop**. At the end it names each file that is not
whole. In the desktop app the check goes on when you close the window, and it remembers what it checked. In a
browser it runs in the page, so closing the tab or locking ends it, and the next page starts anew.

In a terminal, `drive verify --all-unverified` does the same and waits for the end. It exits with status 3 when a
file is not whole. `drive verify --stop` ends the check.

## Copies of the storage

One disk is one copy. The page **Storage and copies** shows where the vault is stored, whether each
place holds everything, and what to do when it does not.

- **Add a second place.** The operator adds it to `service.toml`, as `deploy/README.md` says. The
  service then copies everything by itself and checks every place once a week.
- **Know the provider.** The page says of each place whether its provider was tested, when, and
  what it cannot do. The operator runs that test, as `deploy/README.md` says.
- **Check it without the server.** Give a computer its own way to read the copy. Use an access key
  that can only read:

  ```sh
  drive access add copy --source s3://my-bucket/vault --endpoint https://s3.example.com --region eu-1 --profile copy
  drive access check
  ```

  `copy` after `--profile` is a section of `~/.aws/credentials`. For a disk, `--source /path/to/copy`
  is enough.
- **See what your recovery depends on.** The page **Storage and copies** in the browser, the settings
  of the desktop app and `drive profile` say how the vault is deployed. A vault that was made before
  this choice existed asks for it once; nothing else changes. Only a check with a way of your own, on
  the computer that has it, makes the vault independent of the server.
- **Keep the keys of the storage.** On a bad day you need to reach the bucket without the server.
  Write down with the kit where the copy is and how you sign in at its provider.

- **A folder with a place of its own.** With spread files, a device with full access can choose where the
  new files of a folder go: in the browser in the preview panel of the folder, in the window in
  its menu, or with a command:

  ```sh
  drive placement /Photos --storage second-copy
  drive placement /Photos --inherit
  ```

  Files that are there already stay where they are, and a place that is full gives way to another.
- **A place that is replaced.** When the page says that a place "is being emptied", do not take
  it away. It says what it still waits for, and then that the place "can go".
- **Files that are spread.** When the operator let the service spread the files, each object is at
  some of the places only, and the page says which places "hold a part". To get everything back
  without the server you need all of those places. Note them all with the kit, and give a
  computer a read path to each: `drive access check` then also says whether together they have
  everything.

A copy is not a backup against your own mistakes: a file that you delete forever goes from every
place. Deleted files stay in the trash for 30 days first.

## An account at the service of somebody else

A service can take the accounts of several people. Its administrator then gives you a code. Sign in,
and enter the code where the app asks for it, or run `drive account accept CODE`. It works once.
Being in a shared folder of somebody else needs no such code.

The administrator sees how much you store and never what: no name, no preview and no key. The page
**Settings** and this command show the same to you:

```sh
drive account
```

**What is left when the service ends** depends on where your files are. The app says it before you
create the vault, and in the settings:

| Your choice | When the service is gone |
| --- | --- |
| A bucket of yours that counts | Everything that was shown as saved is in your bucket |
| A mirror in a bucket of yours | Everything up to the revision that the app shows for it |
| Only the storage of the provider | Nothing, but for what you took along |

**Give it a storage of your own.** Make a bucket at another provider, with two identities: one for
the service that can read, write and list but not delete, and one for you that can only read. In
**Settings** choose **Add it**, or:

```sh
drive account storage set mirror s3://my-bucket/vault --endpoint https://s3.example.com --region eu-1 --profile for-the-service
drive access add mine --source s3://my-bucket/vault --endpoint https://s3.example.com --region eu-1 --profile only-read
drive access check
drive refresh-kit vault.kit --out new.kit
```

With `bucket` in place of `mirror`, a change counts as saved only when it is in your bucket; while the
bucket is away, changes wait. Only the check of the third command proves that you can do without the
service. The new kit file names the bucket. The service never deletes in it: what you purge stays
there, encrypted, until you delete it.

**Take everything along.** With or without a bucket, this writes the encrypted files and the records
of the account into a folder. Run it again with the same folder to bring it up to date:

```sh
drive account export /media/usb/drive-export
```

The recovery reader restores from that folder with your kit alone. The export also works after you
lost every device, because it needs only the sign-in.

**When the account is suspended** you still read, download and export everything, and remove a lost
device. You store nothing new. Your shared folders stay readable for their members.

**Close the account** in the settings, or with a command. It first says what is lost, for whom, and
how far your own copy reaches. Then it waits, 30 days if the operator did not choose another time.
Until that day you export, and take it back:

```sh
drive account close
drive account reopen
```

What is in a bucket of yours stays there.

## Pictures, videos and search

A computer with FFmpeg and bubblewrap makes the previews of your files. The service never does it, since it
cannot read them.

- **Watch a video.** Press the picture or the play key. The controls below it are the same in the browser and in
  the desktop app, and stand there before the video plays too. Space pauses, the left and right keys go 5 seconds,
  **M** mutes. The key at the right end shows the video over the whole screen; there the controls go away after
  3 seconds and come back when you move the pointer.
- **Find a place in a video.** The time of the video is a row of small pictures from it. Point at one to see it
  larger with its time, and press to go there. Until a computer has made these pictures, a plain line stands there
  and works the same way.
- **Listen to a song.** Press an audio file and then the play key, in the browser or in the desktop app on Linux.
  The controls are those of a video, without pictures. It stops when you select another file. In a browser, a few
  forms such as AIFF play only where the browser knows them, or from the server.
- **Start a song sooner.** The original has to arrive in parts of up to 8 MB before it sounds. On a slow connection
  choose **128k** below the song: the server then sends it in parts of two seconds. That works only where the operator
  switched on the converter. The app asks first for each song, for the same reasons and with the same limits as for a video below.
- **Watch without a copy.** The desktop app on Linux plays nearly every video itself, straight from the original.
  A browser plays what it can decode. The page repacks or converts the rest while it plays, such as the recording
  of a camera (`.mts`), an old `.avi`, `.wmv` or `.flv`, and Dolby or DTS sound. That is work for the computer in
  front of you: when it is too slow for a very large video, the page says so, and a copy that another computer
  makes plays without that.
- **Watch on a slow connection.** Below every video you choose its quality: Original, 720p or 360p, also before it
  plays. The pressed-in one is what plays, and the line beside it says where it comes from. A computer of yours with FFmpeg makes both
  smaller copies by itself; the original stays as it is, and the copies count in the space of your vault. A quality
  that is gray cannot be had now; point at it to see why. The command line has `drive play <file> --low`.
- **Let the server convert one video.** Where the operator switched it on, 720p and 360p also work before such a
  copy exists; in the desktop app this is for Linux. The app asks first, and the server then converts the video
  live while you watch and saves nothing. For that it gets the key of this one video. It keeps the key only in
  memory and forgets it when you choose Original, open another file, lock, or leave the video for 3 minutes, and the next
  time the app asks again. Meanwhile whoever controls the server can read the video, and could copy its key, which
  goes on opening this version of the file. When that is not all right for a video, wait for the copies above:
  they are made at home, and the server reads nothing.
- **Unzip a ZIP file that is in the vault.** Where the server can download links, a ZIP file has Unzip in its menu.
  The server unzips it into a new folder beside it, or where you choose, encrypts each file, and leaves the ZIP file
  as it is. Nothing comes over your own connection, and your devices can be off meanwhile. For this the app gives the
  server the key of that one file, after asking you. The server holds it in memory and forgets it when it is done, and
  the next ZIP file asks again. Meanwhile whoever controls the server can read what is in it, and could copy the key,
  which goes on opening this version of the file. When that is not all right for a file, download it, unzip it on your
  computer and upload the folder. The command line has `drive unzip <file> [/folder]`.
- **Download a link into the vault.** Where the operator switched it on, the Upload menu has From a link. Paste the
  address of a file, and the server downloads it, encrypts it as it comes and stores it. Your devices can be off
  meanwhile; the file shows in its folder when one of them is on and unlocked, since only a device of yours can
  sign it. If it is a ZIP file, the app asks whether to unzip it: then each file in it is saved by itself in a new
  folder, and nothing comes over your own connection. Transfers shows how far it is, and cancels it. The command
  line has `drive fetch start <link> [/folder]`, with `--unzip` or `--keep-zip`, and `drive fetch list`. A few
  websites do not let the server read a ZIP file in parts; then only one up to 64 MB can be unzipped on the way, and
  you can unzip a larger one afterwards.
  Whoever controls the server can see the link, and the file while it passes through; what is stored is
  encrypted, and the server keeps no key to it. The website sees the address of the server and not yours. It takes
  direct links to files: not pages, and nothing that needs you to sign in.
- **Faster copies.** A computer with a graphics chip that can encode video uses it by itself, after a test.
  Start the daemon with `DRIVE_HARDWARE=off` if you do not want that.

- **See a file before it is there.** While a computer sends a large picture, video or PDF, your other devices
  show a small picture of it above the files of the folder. It is marked as provisional: the file is not saved
  yet, and the picture goes when the upload ends or is canceled. `drive ls --uploading <folder>` lists them.

- **Search in what files say.** A search looks at names and folders, at the text of documents and at the
  tags of pictures, songs and videos. It covers plain text, Markdown, CSV and logs, PDF (the computer needs
  `poppler-utils`), Word, Excel, PowerPoint and OpenDocument files. The position of a photo is left out. Of a
  very long file only the beginning is indexed. Your computer reads the files, encrypts what it found for
  your other devices, and each device searches by itself: nobody else learns what you look for.
- **Files from before.** New files are indexed by themselves. For the ones that you had already, choose
  **Settings > Build the index again**, or run `drive index --rebuild`. It works in the background, on a
  computer or a worker and never in a browser, and `drive index` says how far it is.

### A computer that does the work

A worker is a second computer that makes previews, video copies and the search index while the others are off.
`deploy/README.md` says how to set one up. On a device with full access, **Devices** shows what it does, and you can:

- **Pause** it: it stops at once. **Drain** it: it ends the job in hand and takes no other. **Let it work** ends both.
- Set **Limits**: which work it takes, how many processor cores, how much memory and disk, and between which
  hours of its own day. The command line does the same:

  ```sh
  drive worker cellar
  drive worker cellar pause
  drive worker cellar run --kinds previews,index --cores 2 --memory 4096 --hours 22:00-06:00
  ```

The worker follows an order when it sees it, which takes some seconds. Until then the page says that the order is
not confirmed. If you no longer trust the computer, do not pause it: remove it.

## Share a folder with somebody

A shared folder is a vault of its own that belongs to you. It stands beside your files. The people
in it can open that folder and nothing else of yours.

1. Make the folder. The first time, the drive asks for the unlock passphrase of this computer:

   ```sh
   drive share create "Summer trip"
   ```

   With `--from /Trip` it takes what is in the folder `/Trip` of your vault. Each file is copied,
   read back, and only then the old folder goes to the trash. Earlier versions stay there.

2. Invite a person, by the name that you know them by:

   ```sh
   drive share invite "Summer trip" Anna --role contribute
   ```

   | Role | What the person can do in this folder |
   | --- | --- |
   | `read` | Open and download the files |
   | `contribute` | Also add, change, rename, move and trash files |
   | `manage` | Act for you: also invite and remove people, and delete forever |

3. Give the code to the person yourself, in a message or on paper. It works once, for seven days.
   Alone it opens nothing.

4. The person signs in and types `drive share join CODE`. Their device shows a second code. Let
   them read it to you, on the phone or in person, and approve the device. **Never take this code
   from a message that could come from somebody else.**

   ```sh
   drive pairings --in "Summer trip"
   drive approve REQUEST --code "XXXXX XXXXX XXXXX XXXXX" --label laptop --in "Summer trip"
   ```

Every device joins like this, also a second one of the same person and your own other devices.
They find the folder with `drive share offers` and need no new invitation.

All commands for files work in a shared folder with `--in`:

```sh
drive upload photo.jpg / --in "Summer trip"
drive ls / --in "Summer trip"
drive share move /Photos/2024 --to "Summer trip"
drive share people "Summer trip"
drive share remove "Summer trip" Anna
```

A shared folder can also be a folder of your computer, beside the one of your own vault:

```sh
drive mount ~/Trip --in "Summer trip"
drive sync add ~/Pictures/Trip /Pictures --in "Summer trip"
```

Each belongs to the vault that you named, so later commands about it need the same `--in`. With the
role `read` the mounted folder takes no changes, and there is no synchronization. When you are removed
from the shared folder, both end; the files of a synchronized folder stay on your computer.

In a browser and in the desktop app the same steps are buttons. The shared folders have
the tab **Shared** at the foot: **New shared folder**, **Join a shared folder**, and in each folder
the page **People** beside its settings. To move files between your vault and a shared folder, choose
**Move to another vault** in the menu of the files. It names who gains access before anything moves. A browser that
keeps nothing opens no shared folders.

What you should know:

- **What somebody downloaded stays with them.** To remove a person ends their access to
  everything new and to the server. It cannot take back what is on their computer.
- **You can recover everything in the folder,** also what others put into it. The drive tells
  them before their first upload.
- **The server sees** that the accounts share a folder, their roles, and the sizes and times of
  the changes. It sees no names, neither of files nor of people.
- What the folder holds counts for your storage.
- A role does not change. Remove the person and invite them again with another role.
- A person who leaves with `drive share leave` still has keys to old files. The list of the people
  tells you to remove them, which ends that for everything new.

**The recovery key** of each shared folder is a file in your own vault, in the folder **Recovery
keys of shared folders**. So the one kit in your drawer still reaches everything: `docs/RESTORE.md`
says how. Do not delete that folder, and do not share it. If somebody saw such a file, make a new
key with `drive share new-recovery-key "Summer trip"`.

## Once a year: the recovery drill

This takes a quarter of an hour. It proves that you get your files back with the kit, one copy of
the storage and the reader, and with nothing else. It changes nothing in the vault.

Between two of these, the drive can practise by itself: **Settings, Recovery drill** in the desktop
app, or

```sh
drive drill /path/to/vault.kit
```

It restores a few files with the kit alone, straight from a read path of yours (see above), compares
them with the vault and removes them. That is quick, and it is only a sample on your own computer. The
drill below reads everything and uses nothing of that computer:

1. Take the kit and `recovery-reader.zip` from the place where you keep them, not from your
   computer. That is part of the test.
2. Unpack the zip and open a terminal in its folder `recovery-reader`. Copy the kit there, as
   `vault.kit`.
3. Read every stored file once. It must end with `outcome: complete`:

   ```sh
   linux-x86_64/drive-recover verify --full --key-file vault.kit --source /path/to/copy
   ```

4. Restore one folder. Put one of yours in the place of `Photos`:

   ```sh
   linux-x86_64/drive-recover restore --key-file vault.kit --source /path/to/copy --path /Photos --current-only --output drill
   ```

5. Compare it with the vault, on a computer where the vault is open. It must find no difference:

   ```sh
   drive compare drill/Photos /Photos --full
   ```

6. Delete the restored folder and the copy of the kit. Neither is encrypted:

   ```sh
   rm -r drill vault.kit
   ```

For a bucket, `RESTORE.md` in the same folder says what to put after `--source`, and what each
outcome means. It also has the way for macOS and Windows.

Then look at four more things:

- Is the second copy of the kit still where you think it is?
- Does **Devices** list only devices that you still have? Remove the others.
- Do you have at least two devices with full access?
- Does the operator still have the key of the database backup? `deploy/README.md` says how to try it.

## I lost a device

1. On a device with full access, open **Devices** and remove the lost one, or run `drive revoke NAME`. It
   loses its access at once. What it had on its own disk stays there, behind its passphrase.
2. If the account was signed in there, change the account password too.
3. If the recovery kit was on it, make a new kit, as the next part says.
4. Join the new device as at the start. Leave **Full access** on if it is yours alone.

## I lost the recovery kit, or somebody saw it

You need a device with full access. In the browser, open **Settings** and choose
**Replace a lost kit**. On the command line:

```sh
drive recovery-key begin --out /media/usb/new-kit.txt
drive recovery-key finish /media/usb/new-kit.txt
```

The new kit opens all files, the old ones too. The old kit opens nothing that comes after. It still
opens what it covered before, so keep it from strangers as far as you can. If only one of two copies
was lost and nobody has it, copy the other one.

If you lost the kit and all devices, nobody can restore the files. Not the operator, and not support.

## I lost all my devices

You need the kit and one copy of the storage. You do not need the server or your account. Take your
time: nothing here changes the storage.

**You only want the files.** Any of these three ways gives them back:

- **With the recovery reader.** Follow `RESTORE.md` in `recovery-reader.zip`. This also works when
  the drive does not exist any more.
- **With the desktop app.** Before there is a vault on the computer, its window offers
  **I lost all my devices**. The command line does the same:

  ```sh
  drive restore-recovered start --kit kit.txt --source /path/to/copy --output restored --check
  drive restore-recovered resume --wait
  ```

  The first command only looks. The second one restores.
- **With a browser.** While the server still runs, a browser that has no vault, or whose passphrase
  you forgot, offers **I have only my recovery kit**: the reader and its commands.

**You want to go on with the drive.** Create a new vault, with a new kit, and bring the old one in
with all its versions. The old storage is only read:

```sh
drive sign-in --service https://drive.example.org
drive create-vault --service https://drive.example.org --kit-out new-kit.txt
drive test-kit new-kit.txt
drive import-recovered start --kit old-kit.txt --source /path/to/copy --wait
drive import-recovered status
```

The last command names what could not come. The trash of the old vault stays behind. Keep the old
kit and the old storage until you have opened some files in the new vault.

## The server is lost

Your files are not. Your devices keep their keys, and the copy of the storage has everything.

- **You need a file now.** Use the reader with the kit and the copy, as in the last part.
- **The server comes back.** The operator restores the database from its backup, or starts with an
  empty one and takes the vault in again from the storage. `deploy/shared/README.md` has both ways,
  step by step. Your devices then work as before. If one of them warns about the history, open the
  drive on a device with full access, which decides.
- **There will be no server again.** Restore everything with the reader, and keep the storage until
  you have opened some of the files.

## I changed or forgot my account password

The account password only says who you are. A new one changes nothing in the vault: no file, no key,
no device. Sign in again where the app asks for it. An operator who resets it cannot open your files
that way.

**The unlock passphrase is another thing.** Change it in **Settings** or with
`drive change-passphrase`, on each device for itself. Nobody can reset one that you forgot. Then
remove that device and join it again from another one. Without another device you need the
recovery kit.
