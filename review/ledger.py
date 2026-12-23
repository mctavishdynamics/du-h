#!/usr/bin/env python3
"""The work list of the review: one item for each finding of the reports.

The reports in review/reports/*.md are the only source of items. This program
splits them, refuses a report that it cannot read as a whole, and keeps what
was done with each item in review/state.json. An item closes only with a
proof. `check` succeeds when no item is open.

  ledger.py import          read the reports again; new items are open
  ledger.py next [N]        the N items to work on now (default 5)
  ledger.py show ID         the whole text of an item
  ledger.py start ID...     work on it has begun
  ledger.py fixed ID --proof TEXT [--commit C]
  ledger.py same ID OTHER   the same defect as OTHER; closes when OTHER does
  ledger.py wrong ID --proof TEXT   the finding does not hold
  ledger.py reopen ID --why TEXT
  ledger.py area NAME ID... the part of the code that an item belongs to
  ledger.py list NAME       the open items of an area, in working order
  ledger.py apply FILE      results of a worker, one a line:
                            fixed|wrong ID COMMIT|- the proof in words
  ledger.py status          counts, and every item that is open
  ledger.py check           exit 0 only when everything is closed
"""
import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPORTS, STATE = HERE / "reports", HERE / "state.json"
HEAD = re.compile(r"^## (F\d+-\d{2,3}): (\S.*)$")
FIELD = re.compile(r"^- (severity|kind|where|size|evidence|confidence|needs): *(.*)$")
RANK = ["critical", "high", "medium", "low"]
ALLOWED = {
    "severity": set(RANK),
    "kind": set("bug security data-loss speed ux missing remove ops test docs".split()),
    "size": {"S", "M", "L"},
    "evidence": {"reproduced", "read"},
    "confidence": {"high", "medium", "low"},
}
PARTS = ["What happens", "Why it matters", "Fix", "Done when"]


def read_reports():
    items, wrong = {}, []
    for path in sorted(REPORTS.glob("*.md"), key=lambda p: (len(p.name), p.name)):
        item, fenced = None, False
        for n, line in enumerate(path.read_text().splitlines(), 1):
            at = f"{path.name}:{n}"
            if line.startswith("```"):
                fenced = not fenced
            if not fenced and line.startswith("## "):
                m = HEAD.match(line)
                if not m:
                    wrong.append(f"{at}: a heading that is no finding: {line}")
                    item = None
                    continue
                if m[1] in items:
                    wrong.append(f"{at}: {m[1]} is there twice")
                item = items[m[1]] = {"id": m[1], "title": m[2], "from": at, "text": []}
            elif not fenced and line.startswith("# "):
                item = None
            elif item is not None:
                m = FIELD.match(line)
                if m and m[1] not in item:
                    item[m[1]] = m[2].strip()
                item["text"].append(line)
        if fenced:
            wrong.append(f"{path.name}: a code block that does not end")
    for i in items.values():
        i["text"] = "\n".join(i["text"]).strip()
        for field, allowed in ALLOWED.items():
            if i.get(field) not in allowed:
                wrong.append(f"{i['from']}: {i['id']} has {field} {i.get(field)!r}")
        for part in PARTS:
            if f"**{part}:**" not in i["text"]:
                wrong.append(f"{i['from']}: {i['id']} has no '{part}'")
        i["needs"] = re.findall(r"F\d+-\d{2,3}", i.get("needs", ""))
        for need in i["needs"]:
            if need not in items or need == i["id"]:
                wrong.append(f"{i['from']}: {i['id']} needs {need}, which is no other item")
    if wrong:
        sys.exit("The reports cannot be read as a whole:\n  " + "\n  ".join(wrong))
    if not items:
        sys.exit("There are no reports.")
    return items


def load():
    return json.loads(STATE.read_text()) if STATE.exists() else {}


def save(state):
    order = lambda k: [int(x) for x in re.findall(r"\d+", k)]
    new = STATE.with_suffix(".new")
    new.write_text(json.dumps({k: state[k] for k in sorted(state, key=order)}, indent=1, ensure_ascii=False) + "\n")
    new.replace(STATE)


def closed(state, id, seen=()):
    s = state[id]
    if s["is"] == "same":
        return id not in seen and closed(state, s["as"], (*seen, id))
    return s["is"] in ("fixed", "wrong")


def set_to(state, id, **new):
    """Changes what is known of an item and keeps its area."""
    area = state[id].get("area")
    state[id] = {**new, **({"area": area} if area else {})}


def twins(state, id):
    return [k for k, s in state.items() if s["is"] == "same" and s["as"] == id]


def ready(items, state, area=None):
    out = [i for i in items.values()
           if (area is None or state[i["id"]].get("area") == area) and state[i["id"]]["is"] in ("open", "started") and all(closed(state, n) for n in i["needs"])]
    return sorted(out, key=lambda i: (RANK.index(i["severity"]), "SML".index(i["size"]), i["id"]))


def line(i, state):
    return f"{i['id']:7} {state[i['id']]['is']:8} {i['severity']:8} {i['kind']:9} {i['size']}  {i['title']}"


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("do", choices="import next show start fixed same wrong reopen area list apply status check".split())
    p.add_argument("args", nargs="*")
    p.add_argument("--proof", "--why", dest="proof")
    p.add_argument("--commit")
    a = p.parse_args()
    items, state = read_reports(), load()
    if a.do == "import":
        for id in items:
            state.setdefault(id, {"is": "open"})
        save(state)
    if set(state) != set(items):
        sys.exit(f"The reports and the state differ: {sorted(set(state) ^ set(items))}. Run import; an item never disappears.")
    if a.do in ("show", "start", "fixed", "same", "wrong", "reopen"):
        if not a.args or any(x not in items for x in a.args):
            sys.exit("Name items that exist.")
    if a.do in ("fixed", "wrong", "reopen") and not (a.proof or "").strip():
        sys.exit("Say what proves it.")
    if a.do == "show":
        for x in a.args:
            print(f"## {x}: {items[x]['title']}\n{items[x]['text']}\n\nState: {json.dumps(state[x], ensure_ascii=False)}\n")
            for y in twins(state, x):
                print(f"### The same defect was also reported as {y}: {items[y]['title']}\n{items[y]['text']}\n")
    elif a.do == "start":
        for x in a.args:
            set_to(state, x, **{"is": "started"})
        save(state)
    elif a.do in ("fixed", "wrong"):
        if a.commit:
            subprocess.run(["git", "cat-file", "-e", a.commit + "^{commit}"], cwd=HERE, check=True)
        for x in a.args:
            set_to(state, x, **{"is": a.do, "proof": a.proof}, **({"commit": a.commit} if a.commit else {}))
        save(state)
    elif a.do == "same":
        if len(a.args) != 2 or a.args[0] == a.args[1]:
            sys.exit("Name the item and the other one that it repeats.")
        set_to(state, a.args[0], **{"is": "same", "as": a.args[1]})
        save(state)
    elif a.do == "reopen":
        for x in a.args:
            set_to(state, x, **{"is": "open", "why": a.proof})
        save(state)
    elif a.do == "area":
        name, *ids = a.args
        if not ids or any(x not in items for x in ids):
            sys.exit("Name an area and items that exist.")
        for x in ids:
            state[x]["area"] = name
        save(state)
    elif a.do == "list":
        for i in ready(items, state, a.args[0]):
            print(line(i, state))
    elif a.do == "apply":
        found, wrong = [], []
        for n, row in enumerate(Path(a.args[0]).read_text().splitlines(), 1):
            if not row.strip():
                continue
            m = re.match(r"^(fixed|wrong) (F\d+-\d{2,3}) ([0-9a-f]{7,40}|-) (\S.{15,})$", row)
            if not m or m[2] not in items or (m[1] == "fixed" and m[3] == "-"):
                wrong.append(f"line {n}: {row[:90]}")
                continue
            if m[3] != "-" and subprocess.run(["git", "merge-base", "--is-ancestor", m[3], "HEAD"], cwd=HERE).returncode:
                wrong.append(f"line {n}: {m[3]} is not in this branch")
            found.append(m)
        if wrong:
            sys.exit("Nothing was applied:\n  " + "\n  ".join(wrong))
        for m in found:
            set_to(state, m[2], **{"is": m[1], "proof": m[4]}, **({"commit": m[3]} if m[3] != "-" else {}))
        save(state)
        print(f"{len(found)} applied")
    elif a.do == "next":
        for i in ready(items, state)[: int(a.args[0]) if a.args else 5]:
            print(line(i, state) + f"\n        {i.get('where', '')}")
    if a.do in ("import", "status", "check"):
        left = [i for i in items.values() if not closed(state, i["id"])]
        print(f"{len(items)} items, {len(items) - len(left)} closed, {len(left)} open")
        if a.do == "status":
            for i in sorted(left, key=lambda i: (RANK.index(i["severity"]), i["id"])):
                print(line(i, state))
        if a.do == "check" and left:
            sys.exit(1)


if __name__ == "__main__":
    main()
