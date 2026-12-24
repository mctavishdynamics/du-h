package reader

import (
	"encoding/json"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"du-h/readers/go/internal/wire"
)

func inspect(c Common) (Outcome, string) {
	return run(func(w io.Writer) Outcome { return Inspect(c, w) })
}

func restore(c Common, opt RestoreOptions) (Outcome, string) {
	return run(func(w io.Writer) Outcome { return RestoreCmd(c, opt, w) })
}

func want(t *testing.T, got Outcome, text string, o Outcome, parts ...string) {
	t.Helper()
	if got != o {
		t.Errorf("outcome %v, want %v\n%s", got.Name(), o.Name(), text)
	}
	for _, p := range parts {
		if !strings.Contains(text, p) {
			t.Errorf("output lacks %q\n%s", p, text)
		}
	}
}

func files(t *testing.T, root string) map[string]string {
	t.Helper()
	out := map[string]string{}
	err := filepath.WalkDir(root, func(p string, d os.DirEntry, err error) error {
		if err != nil {
			return err
		}
		rel, _ := filepath.Rel(root, p)
		if d.IsDir() && d.Name() == journalDir {
			return filepath.SkipDir
		}
		if d.Type().IsRegular() && rel != nameMapFile {
			b, err := os.ReadFile(p)
			if err != nil {
				return err
			}
			out[filepath.ToSlash(rel)] = string(b)
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	return out
}

func wantFiles(t *testing.T, root string, w map[string]string) {
	t.Helper()
	g, _ := json.Marshal(files(t, root))
	x, _ := json.Marshal(w)
	if string(g) != string(x) {
		t.Errorf("files\n got  %s\n want %s", g, x)
	}
}

func TestStorageRootNeedsManage(t *testing.T) {
	v := newVault(t)
	r1 := v.begin(nil, [][]byte{storageRoot()})
	o, text := inspect(v.common())
	want(t, o, text, Complete, "storage root: ")

	v.revision(testRev{number: 2, pred: r1, by: v.helper, ops: [][]byte{folderOp(newID(), v.root, "Lost", 0)}, roots: [][]byte{storageRoot()}})
	o, text = inspect(v.common())
	want(t, o, text, MissingRevision, "signer lacks manage", "history: revision 1,")
	if n := strings.Count(text, "storage root: "); n != 1 {
		t.Errorf("%d storage roots, want 1\n%s", n, text)
	}
	_, text = run(func(w io.Writer) Outcome { return List(v.common(), w) })
	if strings.Contains(text, "/Lost") {
		t.Errorf("an operation of the invalid revision applied\n%s", text)
	}

	v = newVault(t)
	r1 = v.begin(nil, nil)
	r2 := v.revision(testRev{number: 2, pred: r1, by: v.helper, ops: [][]byte{folderOp(newID(), v.root, "Kept", 0)}})
	v.revision(testRev{number: 3, pred: r2, by: v.owner, roots: [][]byte{storageRoot()}})
	o, text = inspect(v.common())
	want(t, o, text, Complete, "storage root: ", "history: revision 3,")
}

func TestSavedCheckpoint(t *testing.T) {
	v := newVault(t)
	r1 := v.begin(nil, nil)
	r2 := v.revision(testRev{number: 2, pred: r1, by: v.owner})
	good := v.checkpoint(v.id, 2, r2, v.owner)
	broken := append([]byte(nil), good...)
	broken[len(broken)-1] ^= 1
	manifest := signRecord(wire.TypeManifest, nil, v.owner.key)
	for _, c := range []struct {
		name string
		raw  []byte
		want Outcome
	}{
		{"good", good, Complete},
		{"does not parse", []byte("no record"), DamagedCiphertext},
		{"another record type", manifest, DamagedCiphertext},
		{"bad signature", broken, DamagedCiphertext},
		{"no signature", signRecord(wire.TypeCheckpoint, fields(field{1, v.id[:]}, num(2, 2), field{3, r2[:]}, num(4, 1), field{5, v.owner.id[:]})), DamagedCiphertext},
		{"signed by a contributor", v.checkpoint(v.id, 2, r2, v.helper), DamagedCiphertext},
		{"signed by a stranger", v.checkpoint(v.id, 2, r2, v.stranger), DamagedCiphertext},
		{"stranger above the head", v.checkpoint(v.id, 9, r2, v.stranger), DamagedCiphertext},
		{"another vault", v.checkpoint(newID(), 2, r2, v.stranger), Conflicting},
		{"another revision", v.checkpoint(v.id, 2, r1, v.owner), Conflicting},
		{"above the head", v.checkpoint(v.id, 3, r1, v.owner), MissingRevision},
	} {
		t.Run(c.name, func(t *testing.T) {
			cm := v.common()
			cm.Checkpoint = v.file(c.raw)
			o, text := inspect(cm)
			want(t, o, text, c.want)
		})
	}
}

func TestOnlyTheSavedCheckpointProvesFreshness(t *testing.T) {
	v := newVault(t)
	w := v.device()
	r1 := v.begin([][]byte{
		v.authority(5, fields(field{1, v.id[:]}, field{2, w.pub()})),
		v.authority(6, fields(field{1, v.id[:]}, num(2, 0), num(3, 1))),
	}, nil)
	cp := v.checkpoint(v.id, 1, r1, v.owner, w)
	v.record(cp)
	o, text := inspect(v.common())
	want(t, o, text, Complete, "freshness unverified", "ignored: 1 checkpoint records")
	if strings.Contains(text, "verified current") {
		t.Errorf("a stored checkpoint supports the claim\n%s", text)
	}
	// Nor does one cause a finding, whatever it names.
	v.record(v.checkpoint(v.id, 9, r1, v.owner, w))
	v.record(v.checkpoint(v.id, 1, v.boot, v.owner, w))
	v.record(v.checkpoint(newID(), 1, r1, v.stranger))
	v.record(signRecord(wire.TypeCheckpoint, fields(num(99, 1)), v.owner.key))
	o, text = inspect(v.common())
	want(t, o, text, Complete, "ignored: 5 checkpoint records")
	if strings.Contains(text, "outcome: ") {
		t.Errorf("a stored checkpoint causes a finding\n%s", text)
	}
	c := v.common()
	c.Checkpoint = v.file(cp)
	o, text = inspect(c)
	want(t, o, text, Complete, "verified current as of revision 1, cosigned by 1 of 1")
	if strings.Contains(text, "freshness unverified") {
		t.Errorf("the saved checkpoint does not support the claim\n%s", text)
	}
}

func TestRevisionAboveTheHead(t *testing.T) {
	v := newVault(t)
	v.begin(nil, nil)
	c := v.common()
	c.Revision = 2
	o, text := inspect(c)
	want(t, o, text, MissingRevision, "revision 2 is above the verified head 1")
	o, text = run(func(w io.Writer) Outcome { return List(c, w) })
	want(t, o, text, MissingRevision)
}

func TestKitIsJudgedBeforeTheFork(t *testing.T) {
	v := newVault(t)
	r1 := v.begin(nil, nil)
	next := v.identity()
	a := v.revision(testRev{number: 2, pred: r1, by: v.owner, authority: [][]byte{v.pin(2, next)}})
	v.revision(testRev{number: 2, pred: r1, by: v.owner, ops: [][]byte{folderOp(newID(), v.root, "B", 0)}})

	c := v.common()
	o, text := inspect(c)
	want(t, o, text, Conflicting, "fork: 2 branch heads")

	for name, kit := range map[string]string{
		"foreign identity": v.kit(1, v.identity(), ""),
		"foreign epoch":    v.kit(7, v.identity(), ""),
		"one branch only":  v.kit(2, next, ""),
	} {
		t.Run(name, func(t *testing.T) {
			c := c
			c.KeyFile = kit
			o, text := inspect(c)
			want(t, o, text, WrongKey)
			if strings.Contains(text, "conflicting histories") {
				t.Errorf("the fork was judged\n%s", text)
			}
			out := filepath.Join(t.TempDir(), "out")
			o, text = restore(c, RestoreOptions{Output: out})
			want(t, o, text, WrongKey)
			if _, err := os.Stat(out); err == nil {
				t.Error("a foreign kit wrote an output")
			}
		})
	}

	// The branch that pins the epoch, once it is named, opens with that kit.
	c.KeyFile = v.kit(2, next, "")
	c.Branch = (&Revision{Digest: a}).short()
	_, text = inspect(c)
	if strings.Contains(text, "never pins") || strings.Contains(text, "another recipient") || !strings.Contains(text, "selected branch head") {
		t.Errorf("the named branch did not decide\n%s", text)
	}

	// An epoch that the branches share is decided by their common state.
	v = newVault(t)
	next = v.identity()
	r1 = v.begin([][]byte{v.pin(2, next)}, nil)
	v.revision(testRev{number: 2, pred: r1, by: v.owner, ops: [][]byte{folderOp(newID(), v.root, "A", 0)}})
	v.revision(testRev{number: 2, pred: r1, by: v.owner, ops: [][]byte{folderOp(newID(), v.root, "B", 0)}})
	c = v.common()
	c.KeyFile = v.kit(2, next, "")
	o, text = inspect(c)
	want(t, o, text, Conflicting)
	c.KeyFile = v.kit(2, v.identity(), "")
	o, text = inspect(c)
	want(t, o, text, WrongKey, "pins another recipient")
}

func TestPassphraseFile(t *testing.T) {
	v := newVault(t)
	v.begin(nil, nil)
	c := v.common()
	c.KeyFile = v.kit(1, v.recovery, "open  me ")
	for text, o := range map[string]Outcome{
		"open  me ":                 Complete,
		"open  me \n":               Complete,
		"open  me \r\n":             Complete,
		"open  me \r\na note\r\n\n": Complete,
		"open  me \nsecond line":    Complete,
		"\nopen  me \n":             WrongKey,
		"open  me\n":                WrongKey,
		"open  me \r\r\n":           WrongKey,
	} {
		c.PassphraseFile = v.file([]byte(text))
		got, out := inspect(c)
		if got != o {
			t.Errorf("%q: outcome %v, want %v\n%s", text, got.Name(), o.Name(), out)
		}
	}
}

// tree is a vault with two versions, trash, nested trash and system nodes.
type tree struct {
	*testVault
	docs, note, old, sub, inner, stray, sys, hidden, gone, bad wire.ID
	v1, v2                                                     wire.ID
	head                                                       wire.Digest
}

func newTree(t *testing.T) *tree {
	v := &tree{testVault: newVault(t)}
	for _, id := range []*wire.ID{&v.docs, &v.note, &v.old, &v.sub, &v.inner, &v.stray, &v.sys, &v.hidden, &v.gone, &v.bad} {
		*id = newID()
	}
	r1 := v.begin(nil, nil)
	var ms []wire.Digest
	file := func(content string) (wire.ID, wire.Digest) {
		id, m := v.version(content)
		ms = append(ms, m)
		return id, m
	}
	var m1, m2 wire.Digest
	v.v1, m1 = file("one")
	vo, mo := file("inner")
	vs, msy := file("stray")
	vh, mh := file("hidden")
	r2 := v.revision(testRev{number: 2, pred: r1, by: v.owner, manifests: ms, ops: [][]byte{
		folderOp(v.docs, v.root, "Docs", 0),
		fileOp(v.note, v.docs, "note.txt", v.v1, m1),
		folderOp(v.old, v.docs, "Old", 0),
		folderOp(v.sub, v.old, "Sub", 0),
		fileOp(v.inner, v.sub, "inner.txt", vo, mo),
		fileOp(v.stray, v.root, "stray.txt", vs, msy),
		folderOp(v.sys, v.root, "System", 1),
		fileOp(v.hidden, v.sys, "hidden.txt", vh, mh),
		folderOp(v.gone, v.root, "Gone", 0),
		folderOp(v.bad, v.root, "x\xe2\x82\xffy", 0),
	}})
	v.v2, m2 = v.version("two")
	// Sub goes to trash first, and then the folder that holds it.
	v.head = v.revision(testRev{number: 3, pred: r2, by: v.owner, manifests: []wire.Digest{m2}, ops: [][]byte{
		versionOp(v.note, v.v2, m2), nodeOp(7, v.sub), nodeOp(7, v.old), nodeOp(7, v.stray), nodeOp(10, v.gone), nodeOp(10, v.bad),
	}})
	return v
}

func TestVersionTakesARevisionNumber(t *testing.T) {
	v := newTree(t)
	for n, content := range map[uint64]string{2: "one", 3: "two"} {
		out := filepath.Join(t.TempDir(), "out")
		o, text := restore(v.common(), RestoreOptions{Output: out, Path: "/Docs/note.txt", Version: n})
		want(t, o, text, Complete)
		wantFiles(t, out, map[string]string{"note.txt": content})
	}
	out := filepath.Join(t.TempDir(), "out")
	o, text := restore(v.common(), RestoreOptions{Output: out, Path: "/Docs", Version: 2})
	want(t, o, text, Complete)
	wantFiles(t, out, map[string]string{"Docs/note.txt": "one"})

	// Files that the revision did not touch are left out.
	out = filepath.Join(t.TempDir(), "out")
	o, text = restore(v.common(), RestoreOptions{Output: out, IncludeTrash: true, Version: 3})
	want(t, o, text, Complete)
	wantFiles(t, out, map[string]string{"Docs/note.txt": "two"})

	for _, p := range []string{"", "/Docs", "/Docs/note.txt"} {
		out = filepath.Join(t.TempDir(), "out")
		o, text = restore(v.common(), RestoreOptions{Output: out, Path: p, Version: 1})
		want(t, o, text, Usage, "--version 1")
		wantFiles(t, out, map[string]string{})
	}
}

func TestTrashOption(t *testing.T) {
	v := newTree(t)
	for _, c := range []struct {
		name  string
		opt   RestoreOptions
		want  Outcome
		files map[string]string
	}{
		{"whole vault", RestoreOptions{CurrentOnly: true}, Complete, map[string]string{"Docs/note.txt": "two"}},
		{"whole vault and trash", RestoreOptions{CurrentOnly: true, IncludeTrash: true}, Complete, map[string]string{
			"Docs/note.txt": "two", "Restored trash/Old/Sub/inner.txt": "inner", "Restored trash/stray.txt": "stray"}},
		{"folder", RestoreOptions{CurrentOnly: true, Path: "/Docs"}, Complete, map[string]string{"Docs/note.txt": "two"}},
		{"folder and trash", RestoreOptions{CurrentOnly: true, Path: "/Docs", IncludeTrash: true}, Complete, map[string]string{
			"Docs/note.txt": "two", "Restored trash/Old/Sub/inner.txt": "inner"}},
		{"trashed path without the option", RestoreOptions{Path: "/Docs/Old"}, Usage, map[string]string{}},
		{"trashed path", RestoreOptions{Path: "/Docs/Old", IncludeTrash: true}, Complete, map[string]string{
			"Restored trash/Old/Sub/inner.txt": "inner"}},
	} {
		t.Run(c.name, func(t *testing.T) {
			c.opt.Output = filepath.Join(t.TempDir(), "out")
			o, text := restore(v.common(), c.opt)
			want(t, o, text, c.want)
			wantFiles(t, c.opt.Output, c.files)
		})
	}
}

func TestLongPathsAreReportedBeforeWriting(t *testing.T) {
	v := newVault(t)
	r1 := v.begin(nil, nil)
	long := strings.Repeat("n", 200)
	a, b, f := newID(), newID(), newID()
	ver, m := v.version("deep")
	v.revision(testRev{number: 2, pred: r1, by: v.owner, manifests: []wire.Digest{m}, ops: [][]byte{
		folderOp(a, v.root, long, 0), folderOp(b, a, long, 0), fileOp(f, b, "f.txt", ver, m)}})
	rel := long + "/" + long + "/f.txt"

	out := filepath.Join(t.TempDir(), "out")
	o, text := restore(v.common(), RestoreOptions{Output: out, WindowsNames: true})
	want(t, o, text, Complete, "long path: "+rel+" has ")
	wantFiles(t, out, map[string]string{rel: "deep"}) // reported, not refused

	out = filepath.Join(t.TempDir(), "out")
	o, text = restore(v.common(), RestoreOptions{Output: out})
	want(t, o, text, Complete)
	journal, err := os.ReadFile(filepath.Join(out, journalFile))
	if err != nil {
		t.Fatal(err)
	}
	works := strings.Contains(string(journal), `"longPaths":true`)
	if works == strings.Contains(text, "long path: ") {
		t.Errorf("the probe says %v, the report disagrees\n%s", works, text)
	}
	left, _ := filepath.Glob(filepath.Join(out, journalDir, "probe-*"))
	if len(left) != 0 {
		t.Errorf("the probe left %v", left)
	}
}

func TestExportCatalog(t *testing.T) {
	v := newTree(t)
	export := func(c Common) (map[string]any, map[string]map[string]any) {
		t.Helper()
		out := filepath.Join(t.TempDir(), "catalog.json")
		_, text := run(func(w io.Writer) Outcome { return ExportCatalog(c, out, w) })
		raw, err := os.ReadFile(out)
		if err != nil {
			t.Fatalf("%v\n%s", err, text)
		}
		doc := map[string]any{}
		dec := json.NewDecoder(strings.NewReader(string(raw)))
		dec.UseNumber()
		if err := dec.Decode(&doc); err != nil {
			t.Fatal(err)
		}
		nodes := map[string]map[string]any{}
		last := ""
		for _, n := range doc["nodes"].([]any) {
			nd := n.(map[string]any)
			id := nd["nodeId"].(string)
			if id <= last {
				t.Errorf("node %s is out of order", id)
			}
			last = id
			nodes[id] = nd
			keys(t, nd, "nodeId kind parentId nameBase64 name path mtimeNs trashed purged versions")
			for _, x := range nd["versions"].([]any) {
				keys(t, x.(map[string]any), "versionId manifestDigest revision current purged size fileDigest mtimeNs")
			}
		}
		keys(t, doc, "format vaultId revision headDigest freshness rootId nodes")
		return doc, nodes
	}
	js := func(x any) string { b, _ := json.Marshal(x); return string(b) }
	eq := func(what string, got any, w string) {
		t.Helper()
		if js(got) != w {
			t.Errorf("%s is %s, want %s", what, js(got), w)
		}
	}
	hexOf := func(b []byte) string { return js(hexText(b)) }

	doc, nodes := export(v.common())
	eq("format", doc["format"], `"drive-catalog-export/1"`)
	eq("vaultId", doc["vaultId"], hexOf(v.id[:]))
	eq("revision", doc["revision"], "3")
	eq("headDigest", doc["headDigest"], hexOf(v.head[:]))
	eq("rootId", doc["rootId"], hexOf(v.root[:]))
	if len(nodes) != 8 {
		t.Errorf("%d nodes, want 8 without the root and the system area", len(nodes))
	}
	note := nodes[hexText(v.note[:])]
	eq("path", note["path"], `"/Docs/note.txt"`)
	eq("parentId", note["parentId"], hexOf(v.docs[:]))
	eq("file mtimeNs", note["mtimeNs"], "null")
	vs := note["versions"].([]any)
	first, second := vs[0].(map[string]any), vs[1].(map[string]any)
	one := wire.Hash([]byte("one"))
	eq("versionId", first["versionId"], hexOf(v.v1[:]))
	eq("current", first["current"], "false")
	eq("current", second["current"], "true")
	eq("revision", first["revision"], "2")
	eq("size", first["size"], "3")
	eq("fileDigest", first["fileDigest"], hexOf(one[:]))
	eq("mtimeNs", first["mtimeNs"], "7000000000")
	eq("folder mtimeNs", nodes[hexText(v.docs[:])]["mtimeNs"], "5000000000")
	eq("folder versions", nodes[hexText(v.docs[:])]["versions"], "[]")
	eq("trashed", nodes[hexText(v.old[:])]["trashed"], `{"originalParent":`+hexOf(v.docs[:])+`,"revision":3}`)
	eq("below trash", nodes[hexText(v.inner[:])]["trashed"], "null")
	eq("purged", nodes[hexText(v.gone[:])]["purged"], "true")
	eq("name", nodes[hexText(v.bad[:])]["name"], `"x`+"\ufffd\ufffd"+`y"`)
	eq("nameBase64", nodes[hexText(v.bad[:])]["nameBase64"], `"eOKC/3k="`)

	c := v.common()
	c.IncludeSystem = true
	if _, nodes = export(c); len(nodes) != 10 {
		t.Errorf("%d nodes, want 10 with the system area", len(nodes))
	}

	// An earlier revision keeps the digest of the head.
	c = v.common()
	c.Revision = 1
	doc, nodes = export(c)
	eq("revision", doc["revision"], "1")
	eq("headDigest", doc["headDigest"], hexOf(v.head[:]))
	eq("nodes", doc["nodes"], "[]")

	// At a fork there is no single head.
	f := newVault(t)
	r1 := f.begin(nil, nil)
	f.revision(testRev{number: 2, pred: r1, by: f.owner, ops: [][]byte{folderOp(newID(), f.root, "A", 0)}})
	f.revision(testRev{number: 2, pred: r1, by: f.owner, ops: [][]byte{folderOp(newID(), f.root, "B", 0)}})
	doc, _ = export(f.common())
	eq("revision", doc["revision"], "0")
	eq("headDigest", doc["headDigest"], "null")
	eq("rootId", doc["rootId"], "null")
}

func hexText(b []byte) string {
	const digits = "0123456789abcdef"
	var s []byte
	for _, c := range b {
		s = append(s, digits[c>>4], digits[c&15])
	}
	return string(s)
}

func keys(t *testing.T, m map[string]any, list string) {
	t.Helper()
	names := strings.Fields(list)
	for _, k := range names {
		if _, ok := m[k]; !ok {
			t.Errorf("field %s is absent", k)
		}
	}
	if len(m) != len(names) {
		t.Errorf("%d fields, want %d: %v", len(m), len(names), m)
	}
}

func TestAccessEpochStaysOrRisesByOne(t *testing.T) {
	for _, c := range []struct {
		first, second uint64
		want          Outcome
	}{
		{1, 1, Complete}, {1, 2, Complete}, {5, 5, Complete}, {5, 6, Complete},
		{1, 3, MissingRevision}, {5, 4, MissingRevision},
		{1<<64 - 1, 1, MissingRevision},
	} {
		v := newVault(t)
		r1 := v.revision(testRev{number: 1, epoch: c.first, pred: v.boot, by: v.owner, authority: [][]byte{v.grant(v.owner, capAll)},
			ops: [][]byte{fields(num(1, 1), field{2, v.root[:]}, num(8, 0))}})
		v.revision(testRev{number: 2, epoch: c.second, pred: r1, by: v.owner})
		o, text := inspect(v.common())
		if o != c.want {
			t.Errorf("epoch %d then %d: %s, want %s\n%s", c.first, c.second, o.Name(), c.want.Name(), text)
		}
	}
}

func TestNameMapKeepsEarlierEntries(t *testing.T) {
	v := newVault(t)
	r1 := v.begin(nil, nil)
	a, b := newID(), newID()
	var ms []wire.Digest
	ops := [][]byte{folderOp(a, v.root, "A", 0), folderOp(b, v.root, "B", 0)}
	for _, f := range []struct {
		parent        wire.ID
		name, content string
	}{{a, "x:1", "a1"}, {a, "same:", "from A"}, {b, "y:2", "b2"}, {b, "same?", "from B"}, {b, "x_1", "plain"}} {
		ver, m := v.version(f.content)
		ms = append(ms, m)
		ops = append(ops, fileOp(newID(), f.parent, f.name, ver, m))
	}
	v.revision(testRev{number: 2, pred: r1, by: v.owner, manifests: ms, ops: ops})
	out := filepath.Join(t.TempDir(), "out")
	mapFile := filepath.Join(out, nameMapFile)
	step := func(o Outcome, path, collision string, entries map[string]string, parts ...string) {
		t.Helper()
		got, text := restore(v.common(), RestoreOptions{Output: out, Path: path, WindowsNames: true, Collision: collision})
		want(t, got, text, o, parts...)
		raw, err := os.ReadFile(mapFile)
		if err != nil {
			t.Fatal(err)
		}
		var doc struct {
			Entries []map[string]any `json:"entries"`
		}
		if err := json.Unmarshal(raw, &doc); err != nil {
			t.Fatal(err)
		}
		have := map[string]string{}
		for _, e := range doc.Entries {
			have[e["writtenPath"].(string)] = e["originalName"].(string)
		}
		g, _ := json.Marshal(have)
		w, _ := json.Marshal(entries)
		if string(g) != string(w) || len(doc.Entries) != len(entries) {
			t.Errorf("name map\n got  %s\n want %s", g, w)
		}
	}
	step(Complete, "/A/x:1", "", map[string]string{"x_1": "x:1"})
	step(Complete, "/A/same:", "", map[string]string{"x_1": "x:1", "same_": "same:"})
	step(Complete, "/B/y:2", "", map[string]string{"x_1": "x:1", "same_": "same:", "y_2": "y:2"})
	step(Complete, "/B/y:2", "", map[string]string{"x_1": "x:1", "same_": "same:", "y_2": "y:2"}, "; 0 changes")
	// A skipped file does not take over the entry of the file that is there.
	step(IncompleteRestore, "/B/same?", "", map[string]string{"x_1": "x:1", "same_": "same:", "y_2": "y:2"}, "; 0 changes")
	// A written one does, and one written under its own name removes it.
	step(Complete, "/B/same?", "overwrite", map[string]string{"x_1": "x:1", "same_": "same?", "y_2": "y:2"})
	step(Complete, "/B/x_1", "overwrite", map[string]string{"same_": "same?", "y_2": "y:2"})

	// The form of another writer, with more fields, survives a repeat.
	other := `{"entries":[{"reason":"r","extra":12345678901234567890,"originalNameBase64":"cQ==","originalName":"q","writtenPath":"z"}],"format":"drive-restore-name-map/1"}`
	if err := os.WriteFile(mapFile, []byte(other), 0o644); err != nil {
		t.Fatal(err)
	}
	step(Complete, "/B/y:2", "", map[string]string{"z": "q", "y_2": "y:2"})
	if raw, _ := os.ReadFile(mapFile); !strings.Contains(string(raw), "12345678901234567890") {
		t.Errorf("a field of an earlier entry changed\n%s", raw)
	}

	// A file of the user in its place stays.
	if err := os.WriteFile(mapFile, []byte("mine"), 0o644); err != nil {
		t.Fatal(err)
	}
	o, text := restore(v.common(), RestoreOptions{Output: out, Path: "/B/y:2", WindowsNames: true})
	want(t, o, text, DestinationProblem, "is left as it is")
	if raw, _ := os.ReadFile(mapFile); string(raw) != "mine" {
		t.Errorf("the file was replaced by %s", raw)
	}
}
