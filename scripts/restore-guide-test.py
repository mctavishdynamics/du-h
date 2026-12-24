#!/usr/bin/env python3
"""Follows docs/RESTORE.md literally: unpacks the download, and runs every
command of the guide in order against an S3 server that checks signatures,
with a new home folder. The restored files must be those of the fixture.

  scripts/restore-guide-test.py target/recovery/recovery-reader.zip

DRIVE_TEST_S3FS names the s3s-fs server. The step for the second reader needs
rclone (DRIVE_TEST_RCLONE names another command for it).
"""
import json, os, re, shutil, socket, subprocess, sys, tempfile, time, zipfile

repo = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
bundle = os.path.abspath(sys.argv[1])
server = os.environ.get("DRIVE_TEST_S3FS") or sys.exit("set DRIVE_TEST_S3FS to an s3s-fs program")
rclone = os.environ.get("DRIVE_TEST_RCLONE") or shutil.which("rclone")
work = tempfile.mkdtemp(prefix="restore-guide-")
s3 = None
try:
    with zipfile.ZipFile(bundle) as z:
        for info in z.infolist():
            path = z.extract(info, work)
            os.chmod(path, info.external_attr >> 16 & 0o777)
    folder = os.path.join(work, "recovery-reader")
    history = os.path.join(repo, "fixtures/archives/history")
    shutil.copy(os.path.join(history, "vault.kit"), folder)
    shutil.copytree(os.path.join(history, "store"), os.path.join(work, "s3/my-bucket/vault"))
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    s3 = subprocess.Popen(
        [server, "--host", "127.0.0.1", "--port", str(port), "--access-key", "AKGUIDE",
         "--secret-key", "guide/secret+key", os.path.join(work, "s3")],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(100):
        with socket.socket() as s:
            if s.connect_ex(("127.0.0.1", port)) == 0:
                break
        time.sleep(0.05)

    home = os.path.join(work, "home")
    os.mkdir(home)
    env = {"HOME": home, "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "WORK": work}
    guide = open(os.path.join(folder, "RESTORE.md"), encoding="utf-8").read()
    blocks = re.findall(r"^```sh\n(.*?)^```$", guide, re.M | re.S)
    assert len(blocks) == 9, f"{len(blocks)} commands in the guide"

    def run(text):
        return subprocess.run(["bash", "-e", "-c", text], cwd=folder, env=env, text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

    # Before step 2 the message must say what to write into which file.
    first = run(f"linux-x86_64/drive-recover inspect --key-file vault.kit --source s3://my-bucket/vault --endpoint http://127.0.0.1:{port}")
    assert first.returncode == 11 and "aws_access_key_id" in first.stdout and home in first.stdout, first.stdout

    skipped = 0
    for b in blocks:
        for example, real in {"https://s3.example.com": f"http://127.0.0.1:{port}", "YOUR-ACCESS-KEY": "AKGUIDE",
                              "YOUR-SECRET-KEY": "guide/secret+key", "--region eu-1": "--region us-east-1",
                              "--s3-region eu-1": "--s3-region us-east-1"}.items():
            b = b.replace(example, real)
        name = b.split("\n")[0]
        if b.startswith("rclone "):
            if not rclone:
                print(f"SKIPPED, no rclone: {name}")
                shutil.copytree(os.path.join(work, "s3/my-bucket/vault"), os.path.join(folder, "archive-copy"))
                skipped = 1
                continue
            b = rclone + b[len("rclone"):]
        r = run(b)
        assert r.returncode == 0, f"exit {r.returncode}: {b}\n{r.stdout}"
        print(f"ok   {name}")

    cases = json.load(open(os.path.join(repo, "fixtures/manifest.json"), encoding="utf-8"))["cases"]
    want = {p for c in cases if c["name"] == "history-restore-all" for p in c["expect"]["files"]}
    # The file contents: every reader checked them against the digests in the
    # manifests; here both outputs must also be the same bytes.
    trees = []
    for out in ("restored", "restored-from-copy"):
        tree = {}
        for d, dirs, fs in os.walk(os.path.join(folder, out)):
            dirs[:] = [x for x in dirs if x != ".drive-restore"]
            for f in fs:
                path = os.path.join(d, f)
                tree[os.path.relpath(path, os.path.join(folder, out))] = open(path, "rb").read()
        assert set(tree) == want, f"{out}: {sorted(set(tree) ^ want)}"
        tree.pop("restore-name-map.json")
        trees.append(tree)
    assert trees[0] == trees[1], "the readers restored different files"
    print(f"both readers restored the {len(want)} files of the fixture" + (", but the copy was not made with rclone" if skipped else ""))
finally:
    if s3:
        s3.kill()
        s3.wait()
    shutil.rmtree(work, ignore_errors=True)
