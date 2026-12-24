#!/usr/bin/env python3
"""Damages archives at random and compares the two readers.

  scripts/reader-differential.py [--runs 500] [--seed 1] [--only N]

Each run changes one stored file of a fixture (a record, the bootstrap or an
object): a flipped bit, a cut, an insertion or overwritten bytes. Both readers
then run `verify --full`. They must not crash, and must give the same exit code
and the same number of verified versions. A run depends only on the seed and its
number, so `--seed S --only N` repeats it and keeps the damaged copy.

DRIVE_RECOVER and DRIVE_RECOVER_GO name programs that are built already.
"""
import argparse, concurrent.futures, os, random, re, shutil, subprocess, sys, tempfile

repo = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# Each fixture with the options that its reading needs.
FIXTURES = [
    ("snapshot", []),
    ("history-fork-continued", []),
    ("snapshot-bridges-gap", ["--from-snapshot", "6"]),
    ("continuation-by-device-of-removed-owner", []),
    ("continuation-over-a-removal", []),
    ("body-forbidden-operation-repaired", []),
    ("keys-false-envelopes", []),
    ("snapshot-of-earlier-epoch", ["--from-snapshot", "3"]),
]


def files_of(store):
    out = []
    for d, _, names in os.walk(store):
        out += [os.path.relpath(os.path.join(d, n), store) for n in names]
    return sorted(out)


def mutate(rng, data):
    """The damaged bytes and what was done."""
    b = bytearray(data)
    # Half of the damage goes into the head of the file, with its structure.
    at = rng.randrange(min(120, len(b)) if rng.random() < 0.5 else len(b))
    kind = rng.choice(["flip", "flip", "cut", "insert", "overwrite"])
    if kind == "flip":
        bit = rng.randrange(8)
        b[at] ^= 1 << bit
        return b, f"flip bit {bit} of byte {at}"
    if kind == "cut":
        return b[:at], f"cut to {at} bytes"
    some = bytes(rng.randrange(256) for _ in range(rng.randrange(1, 9)))
    if kind == "insert":
        b[at:at] = some
    else:
        b[at:at + len(some)] = some
    return b, f"{kind} {some.hex()} at byte {at}"


def run(program, kit, store, options):
    r = subprocess.run([program, "verify", "--full", "--key-file", kit, "--source", store, *options],
                       capture_output=True, text=True, errors="replace", timeout=120)
    text = r.stdout + r.stderr
    count = re.search(r"(\d+) of (\d+) versions", r.stdout)
    crashed = r.returncode < 0 or r.returncode == 101 or "panicked at" in text or "goroutine " in text
    return crashed, r.returncode, count.groups() if count else ("0", "0"), text


def one(number, seed, programs, work, keep):
    rng = random.Random(f"{seed}/{number}")
    name, options = FIXTURES[number % len(FIXTURES)]
    archive = os.path.join(repo, "fixtures/archives", name)
    store = os.path.join(work, f"run-{number}")
    shutil.copytree(os.path.join(archive, "store"), store)
    try:
        # Few objects and one bootstrap stand beside many records.
        areas = {}
        for f in files_of(store):
            areas.setdefault(f.split(os.sep)[1], []).append(f)
        area = rng.choice(["records", "records", "records", "bootstrap", "objects"])
        victim = rng.choice(areas[area])
        path = os.path.join(store, victim)
        os.chmod(path, 0o644)
        with open(path, "rb") as f:
            changed, what = mutate(rng, f.read())
        with open(path, "wb") as f:
            f.write(changed)
        got = [run(p, os.path.join(archive, "vault.kit"), store, options) for p in programs]
        good = not any(g[0] for g in got) and got[0][1:3] == got[1][1:3]
        report = None
        if not good or keep:
            report = f"run {number} of seed {seed}: {name}/{victim}: {what}\n" + "".join(
                f"--- {title}: exit {g[1]}, verified {" of ".join(g[2])}{', CRASHED' if g[0] else ''}\n{g[3]}"
                for title, g in zip(("Rust", "Go"), got))
        return good, report
    finally:
        if not keep:
            shutil.rmtree(store)


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("--runs", type=int, default=500)
    a.add_argument("--seed", type=int, default=1)
    a.add_argument("--only", type=int)
    a = a.parse_args()
    work = tempfile.mkdtemp(prefix="reader-differential-")
    programs = [os.environ.get("DRIVE_RECOVER"), os.environ.get("DRIVE_RECOVER_GO")]
    if not programs[0]:
        subprocess.run(["cargo", "build", "--quiet", "-p", "drive-recover"], cwd=repo, check=True)
        programs[0] = os.path.join(os.environ.get("CARGO_TARGET_DIR", os.path.join(repo, "target")), "debug/drive-recover")
    if not programs[1]:
        programs[1] = os.path.join(work, "drive-recover-go")
        subprocess.run(["go", "build", "-o", programs[1], "./cmd/drive-recover-go"], cwd=os.path.join(repo, "readers/go"), check=True)
    programs = [os.path.abspath(p) for p in programs]
    if a.only is not None:
        good, report = one(a.only, a.seed, programs, work, True)
        print(report, f"\nthe damaged copy is {work}/run-{a.only}")
        sys.exit(not good)
    try:
        with concurrent.futures.ThreadPoolExecutor(min(8, os.cpu_count() or 1)) as pool:
            results = list(pool.map(lambda n: one(n, a.seed, programs, work, False), range(a.runs)))
    finally:
        shutil.rmtree(work, ignore_errors=True)
    bad = [report for good, report in results if not good]
    for report in bad[:10]:
        print(report)
    print(f"{a.runs} damaged archives of seed {a.seed}: the readers disagree or crash on {len(bad)}")
    sys.exit(bool(bad))


main()
