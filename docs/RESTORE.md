# Get your files back

You need three things:

1. your **recovery kit**, the text file that starts with `DRIVE RECOVERY KIT`;
2. the **stored files**: the bucket, or a copy of the storage folder;
3. the **recovery reader**, the program beside this guide.

You do not need the service, an account, a database or any password of the drive. The
reader only reads the storage. It never changes it, so you cannot make things worse.
You can stop any command and run it again.

The examples use these values. Put your own in their place:

| Example | What it is |
| --- | --- |
| `vault.kit` | your recovery kit |
| `s3://my-bucket/vault` | the bucket and the folder in it |
| `https://s3.example.com` | the endpoint, the address of your storage provider |
| `eu-1` | the region |
| `restored` | a new folder for your files |

**Your kit says where the files are.** Open it in a text editor and look for `Where the
files are`. A kit from before December 2026 has no such line; then run `inspect` below
with any `--source`, which shows what the kit knows. The storage can have moved since
the kit was made. If so, look at the bills and the web page of your storage provider.

## 1. Pick the reader

Unpack the download. In the folder `recovery-reader`:

- **Linux on a PC**: `linux-x86_64/drive-recover`. It reads buckets and folders.
  Go on with step 2.
- **macOS, Windows, or Linux on ARM**: `drive-recover-go` in the folder of your system.
  It reads folders only, so copy the bucket to a disk first: see
  [Without drive-recover](#without-drive-recover).

Open a terminal in the folder `recovery-reader` and put your kit there. This checks that
the download is whole:

```sh
sha256sum -c --quiet SHA256SUMS
```

This tries the reader on the sample vault. It must end with `outcome: complete`:

```sh
linux-x86_64/drive-recover verify --full --key-file sample/vault.kit --source sample/store
```

## 2. Tell the reader the keys of the bucket

Skip this step when the stored files are in a folder.

On the web page of your storage provider, make a new access key that can **only read**
the bucket. If the provider cannot limit a key, any key of the bucket works. The reader
takes it from a file, never from the command line:

```sh
mkdir -p ~/.aws
cat > ~/.aws/credentials <<'END'
[default]
aws_access_key_id = YOUR-ACCESS-KEY
aws_secret_access_key = YOUR-SECRET-KEY
END
chmod 600 ~/.aws/credentials
```

If you already have such a file, do not run this. Add a section with another name, such
as `[restore]`, and add `--profile restore` to each command.

## 3. Look

```sh
linux-x86_64/drive-recover inspect --key-file vault.kit \
  --source s3://my-bucket/vault --endpoint https://s3.example.com --region eu-1
```

For a folder, `--source /path/to/the/copy` is enough, without endpoint and region. The
folder is the one that holds `archive`. The last lines say `outcome: complete`, or what
is wrong; the table below says what to do. This lists your files:

```sh
linux-x86_64/drive-recover list --key-file vault.kit \
  --source s3://my-bucket/vault --endpoint https://s3.example.com --region eu-1
```

When you have two copies of the storage, give `--source` twice. What is damaged in one
comes from the other.

**The files can be spread.** When the page **Storage and copies** said that a place *holds a
part of the files*, no place alone has everything. Give every one of them, each with its own
`--source`. If you forget one, the reader says `missing objects` and names what it lacks;
nothing is broken, so add the missing place and run it again. Buckets with other addresses or
keys can be copied to folders first, for example with `rclone copy`; give those folders.

## 4. Restore

Choose a disk with enough space. The reader compares the space before it starts and
stops with both numbers when it is too small.

```sh
linux-x86_64/drive-recover restore --key-file vault.kit \
  --source s3://my-bucket/vault --endpoint https://s3.example.com --region eu-1 \
  --output restored --include-trash
```

This gives you every file, every older version as `name (rev 12).txt`, and the trash in
`Restored trash`. Useful options:

- `--current-only`: no older versions.
- `--path /Photos`: only this folder or file.
- `--windows-names`: names that Windows accepts, for a disk that goes there.

**It stopped, or you stopped it?** Run the same command again. It goes on where it was.

`restore-name-map.json` in the output lists files whose name had to change.

At the end, check once more that nothing was lost in the storage:

```sh
linux-x86_64/drive-recover verify --full --key-file vault.kit \
  --source s3://my-bucket/vault --endpoint https://s3.example.com --region eu-1
```

## Shared folders

A shared folder of yours is a vault of its own in the same storage. Its kit is in your vault, so
restore your vault first. Then look into `restored/Recovery keys of shared folders`: each file
there opens one shared folder. The name says which one, and with several keys the highest number
is the newest. Use it like your own kit, with another output:

```sh
linux-x86_64/drive-recover restore \
  --key-file "restored/Recovery keys of shared folders/Summer trip (0123456789ab, key 1).kit" \
  --source s3://my-bucket/vault --endpoint https://s3.example.com --region eu-1 \
  --output "Summer trip"
```

A shared folder of somebody else has its kit with that person.

## What the outcome means

Each command ends with its outcome. `echo $?` shows the number.

| Number | Outcome | What to do |
| --- | --- | --- |
| 0 | complete | Everything that you asked for is there. |
| 2 | usage | An option is wrong, or names something that is not there. Read the message and correct the command. |
| 10 | wrong key | The kit is for another vault, or it is damaged, or the passphrase is wrong. Try your second copy of the kit and check the bucket and the folder. |
| 11 | insufficient access | The storage did not answer or refused the key. Nothing is known to be lost. Check endpoint, region, key and network, then run the command again. |
| 12 | unsupported format | A newer program wrote this. Get a newer reader. |
| 20 | missing objects | Some stored files are gone, or the source is not the right folder. The message names what is missing; the rest was restored. Add a second copy of the storage with another `--source`. |
| 21 | missing revision | A part of the list of changes is lost. The newest changes can be missing. Add a second copy. If the message offers `--from-snapshot N`, add that to the command. |
| 22 | damaged ciphertext | Some stored files are damaged. The rest was restored. Add a second copy. Without one, `--salvage` writes what can still be read into `Unverified salvage`. |
| 23 | conflicting histories | Two devices wrote different lists of changes. Run `inspect` and choose one with `--branch`. Restore the other into another folder. |
| 30 | incomplete restore | Some files were not written, for example because another file had their name. The list says which. Correct that and run the command again. |
| 31 | destination problem | The output disk is full or cannot be written. Make space or choose another folder, then run the command again. |

When you are not sure, keep the storage as it is. Do not delete the bucket and do not
end the contract until you have opened some restored files.

## Without drive-recover

`drive-recover-go` reads a folder. Copy the bucket with
[rclone](https://rclone.org/downloads/), a free program for all systems. It needs disk
space for the whole archive, besides the space for the restored files.

```sh
rclone copy --s3-provider Other --s3-env-auth --s3-endpoint https://s3.example.com \
  --s3-region eu-1 :s3:my-bucket/vault archive-copy
```

`--s3-env-auth` takes the keys from the file of step 2. On Windows that file is
`%USERPROFILE%\.aws\credentials`. Write the command on one line there. Running it again
copies only what is missing.

Then use the program in the folder of your system. The commands and options are those
above, with the folder as the source. On a Mac with Apple silicon it is
`macos-apple-silicon/drive-recover-go`, on Windows
`windows-x86_64\drive-recover-go.exe`, and on Linux:

```sh
linux-x86_64/drive-recover-go restore --key-file vault.kit --source archive-copy \
  --output restored-from-copy --include-trash
```

macOS may refuse a downloaded program. This allows it:
`xattr -dr com.apple.quarantine recovery-reader`. Windows may show a blue window; choose
`More info`, then `Run anyway`.

If no program here runs on your computer, any Linux PC will do, also one started from a
USB stick. As the last way, `ARCHIVE-FORMAT.md` describes every byte of the archive, and
`source` holds both readers.
