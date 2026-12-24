package reader

import (
	"bufio"
	"bytes"
	"crypto/rand"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"reflect"
	"sort"
	"strings"
	"time"
	"unicode/utf8"

	"golang.org/x/text/unicode/norm"
	"lukechampine.com/blake3"

	"du-h/readers/go/internal/names"
	"du-h/readers/go/internal/wire"
)

// Names of the reader's own entries in the output.
const (
	journalDir   = ".drive-restore"
	journalFile  = ".drive-restore/journal"
	nameMapFile  = "restore-name-map.json"
	trashFolder  = "Restored trash"
	salvageDir   = "Unverified salvage"
	partialStart = ".drive-partial-"
)

const progressEvery = 10 * time.Second

// nameMapFormat names the form of the name map.
const nameMapFormat = "drive-restore-name-map/1"

// maxPath is the path length in characters that every destination takes.
const maxPath = 260

// RestoreOptions are the options of the restore command.
type RestoreOptions struct {
	Output        string
	Path          string
	Version       uint64 // the committing revision of one version
	CurrentOnly   bool
	IncludeTrash  bool
	IncludeSystem bool
	Collision     string // skip, keep-both, overwrite
	WindowsNames  bool
	Salvage       bool
	IgnoreSpace   bool
}

// Probe is what the destination probe found.
type Probe struct {
	CaseInsensitive bool `json:"caseInsensitive"`
	NormInsensitive bool `json:"normalizationInsensitive"`
	WindowsRules    bool `json:"windowsRules"`
	LongPaths       bool `json:"longPaths"` // a path over maxPath characters could be created
	Forced          bool `json:"forced,omitempty"`
	Ran             bool `json:"ran"`
}

type destDir struct {
	rel     string
	entries []*entry
}

type entry struct {
	stored   []byte
	node     *Node
	version  *Version
	folder   bool
	sub      *destDir
	origPath string // original location, for trash and retained versions
	reason   string // why it is mapped, beyond the name rules
	written  string
	rel      string
	mtime    int64
	hasMTime bool
	synth    bool // a folder of the reader, such as Restored trash
}

type journalLine struct {
	T        string `json:"t"`
	Path     string `json:"path,omitempty"`
	Version  string `json:"version,omitempty"`
	Digest   string `json:"digest,omitempty"`
	Segments int    `json:"segments,omitempty"`
	Probe    *Probe `json:"probe,omitempty"`
}

type restorer struct {
	a       *Archive
	cat     *Catalog
	opt     RestoreOptions
	root    *os.Root
	probe   Probe
	journal *os.File
	done    map[string]journalLine // finished entries by path
	dirs    map[string]bool
	segs    map[string]int // durable segments by partial path
	nameMap []map[string]string
	changes int
	files   int
	bytes   uint64
	same    int
	skipped []string
	placed  map[string]bool // files that this run wrote or found unchanged, by path
	total   uint64
	shown   time.Time
	only    *Version // the one version that --version selects
	matched int      // files with a version of the revision of --version
	left    int      // items of the trash that were left out
	full    error    // the write error that every later file meets as well
	out     io.Writer
}

// Restore writes the selected entries into the output directory.
func (a *Archive) Restore(cat *Catalog, opt RestoreOptions, out io.Writer) {
	r := &restorer{a: a, cat: cat, opt: opt, out: out,
		done: map[string]journalLine{}, dirs: map[string]bool{}, segs: map[string]int{}, placed: map[string]bool{}}
	// A wrong selection creates nothing in the output.
	top, err := r.plan()
	if err != nil {
		a.Report.AddErr(err)
		return
	}
	if err := os.MkdirAll(opt.Output, 0o755); err != nil {
		a.Report.Add(DestinationProblem, "cannot create the output %s: %v", opt.Output, err)
		return
	}
	root, err := os.OpenRoot(opt.Output)
	if err != nil {
		a.Report.Add(DestinationProblem, "cannot open the output %s: %v", opt.Output, err)
		return
	}
	defer root.Close()
	r.root = root
	if err := r.openJournal(); err != nil {
		a.Report.Add(DestinationProblem, "cannot write the restore journal: %v", err)
		return
	}
	defer r.journal.Close()
	r.runProbe()
	r.assign(top, true)
	r.reportLongPaths(top)
	need := r.need(top)
	if free, ok := freeSpace(opt.Output); ok {
		r.total = need
		fmt.Fprintf(os.Stderr, "restore: %d bytes to write, %d bytes free; stopping is safe, the same command continues\n", need, free)
		if free < need && !opt.IgnoreSpace {
			a.Report.Add(DestinationProblem, "the restore needs %d bytes and %s has %d free; choose another disk, or start anyway with --ignore-space", need, opt.Output, free)
			return
		}
	}
	r.write(top)
	r.writeNameMap()
	for _, s := range r.skipped {
		fmt.Fprintf(out, "skipped: %s\n", Shown(s))
	}
	for _, m := range r.nameMap {
		fmt.Fprintf(out, "mapped: %q -> %s (%s)\n", m["originalName"], Shown(m["writtenPath"]), Shown(m["reason"]))
	}
	if r.left == 1 {
		fmt.Fprintln(out, "1 item in the trash was not restored; add --include-trash to restore it")
	} else if r.left > 1 {
		fmt.Fprintf(out, "%d items in the trash were not restored; add --include-trash to restore them\n", r.left)
	}
	fmt.Fprintf(out, "restore: %d files written (%d bytes), %d unchanged, %d skipped, %d mapped names; %d changes\n",
		r.files, r.bytes, r.same, len(r.skipped), len(r.nameMap), r.changes)
}

// need counts the bytes of the files that are not there yet.
func (r *restorer) need(d *destDir) uint64 {
	var sum uint64
	for _, e := range d.entries {
		if e.folder {
			sum += r.need(e.sub)
			continue
		}
		if r.mine(e.rel, e) {
			if _, err := r.root.Lstat(e.rel); err == nil {
				continue
			}
		}
		if m, err := r.a.LoadManifest(e.version); err == nil {
			sum += m.Size
		}
	}
	return sum
}

// mine reports whether an earlier run wrote this entry at rel.
func (r *restorer) mine(rel string, e *entry) bool {
	if e.folder {
		return r.dirs[rel]
	}
	j, ok := r.done[rel]
	return ok && j.Version == hex.EncodeToString(e.version.ID[:])
}

// writeFailed records a problem of the destination with one entry. An
// entry that is not written makes the restore incomplete.
func (r *restorer) writeFailed(rel, what string, err error) {
	if stopsRestore(err) {
		r.full = err
		if !diskFull(err) {
			r.a.Report.Add(DestinationProblem, "the output is on a read-only disk; choose another, then run the command again")
		} else {
			r.a.Report.Add(DestinationProblem, "the disk is full; free space or choose another disk, then run the same command again")
		}
	} else {
		r.a.Report.Add(DestinationProblem, "%s: %s: %v", rel, what, err)
	}
	r.notRestored(rel)
}

func (r *restorer) notRestored(rel string) {
	r.a.Report.Add(IncompleteRestore, "%s was not restored", rel)
}

// ---- journal ----

func (r *restorer) openJournal() error {
	if fi, err := r.root.Lstat(journalDir); err == nil && !fi.IsDir() {
		return fmt.Errorf("%s exists and is not a folder", journalDir)
	}
	if err := r.root.Mkdir(journalDir, 0o700); err != nil && !errors.Is(err, fs.ErrExist) {
		return err
	}
	if data, err := r.root.ReadFile(journalFile); err == nil {
		sc := bufio.NewScanner(bytes.NewReader(data))
		sc.Buffer(make([]byte, 1<<16), 1<<24)
		for sc.Scan() {
			var l journalLine
			if json.Unmarshal(sc.Bytes(), &l) != nil {
				continue // a torn last line after power loss
			}
			switch l.T {
			case "done":
				r.done[l.Path] = l
			case "dir":
				r.dirs[l.Path] = true
			case "segment":
				r.segs[l.Path] = l.Segments
			}
		}
	}
	f, err := r.root.OpenFile(journalFile, os.O_WRONLY|os.O_APPEND|os.O_CREATE, 0o600)
	if err != nil {
		return err
	}
	r.journal = f
	return nil
}

func (r *restorer) log(l journalLine) {
	b, _ := json.Marshal(l)
	b = append(b, '\n')
	if _, err := r.journal.Write(b); err == nil {
		_ = r.journal.Sync()
	}
}

// ---- probe ----

func (r *restorer) runProbe() {
	if r.opt.WindowsNames {
		r.probe = Probe{CaseInsensitive: true, NormInsensitive: true, WindowsRules: true, Forced: true}
		r.log(journalLine{T: "probe", Probe: &r.probe})
		fmt.Fprintf(r.out, "destination rules: Windows rules forced (case-insensitive, normalization-insensitive)\n")
		return
	}
	strict := Probe{CaseInsensitive: true, NormInsensitive: true, WindowsRules: true}
	var rnd [8]byte
	_, _ = rand.Read(rnd[:])
	dir := journalDir + "/probe-" + hex.EncodeToString(rnd[:])
	if err := r.root.Mkdir(dir, 0o700); err != nil {
		r.probe = strict
	} else {
		r.probe = Probe{Ran: true}
		create := func(n string) bool {
			f, err := r.root.OpenFile(dir+"/"+n, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
			if err != nil {
				return false
			}
			f.Close()
			return true
		}
		exists := func(n string) bool { _, err := r.root.Lstat(dir + "/" + n); return err == nil }
		if !create("case-aB") || exists("case-Ab") {
			r.probe.CaseInsensitive = true
		}
		nfc, nfd := "norm-é", "norm-é"
		if !create(nfc) || exists(nfd) {
			r.probe.NormInsensitive = true
		}
		for _, n := range []string{"w<", "w>", "w:", "w\"", "w\\", "w|", "w?", "w*", "w\x01", "aux", "COM1.txt", "LPT¹", "trail.", "trail "} {
			if !create(n) {
				r.probe.WindowsRules = true
				break
			}
		}
		if !r.probe.WindowsRules {
			// The volume must also list each name back with its exact bytes.
			if d, err := r.root.Open(dir); err == nil {
				listed, _ := d.Readdirnames(-1)
				d.Close()
				have := map[string]bool{}
				for _, n := range listed {
					have[n] = true
				}
				for _, n := range []string{"trail.", "trail ", "w:", "aux"} {
					if !have[n] {
						r.probe.WindowsRules = true
					}
				}
			}
		}
		r.probe.LongPaths = r.probeLongPath(dir)
		if err := r.root.RemoveAll(dir); err != nil {
			fmt.Fprintf(r.out, "note: cannot remove the probe folder %s: %v\n", dir, err)
		}
	}
	r.log(journalLine{T: "probe", Probe: &r.probe})
	if !r.probe.Ran {
		fmt.Fprintf(r.out, "destination rules: the probe could not run; assuming the strictest rules\n")
	} else {
		fmt.Fprintf(r.out, "destination rules: case-insensitive %v, normalization-insensitive %v, Windows rules %v, paths over %d characters %v\n",
			r.probe.CaseInsensitive, r.probe.NormInsensitive, r.probe.WindowsRules, maxPath, r.probe.LongPaths)
	}
}

// fullLen is the length in characters of the full path of an output entry.
func (r *restorer) fullLen(rel string) int {
	abs, err := filepath.Abs(r.opt.Output)
	if err != nil {
		abs = r.opt.Output
	}
	return utf8.RuneCountInString(filepath.Join(abs, filepath.FromSlash(rel)))
}

// probeLongPath tests whether a file whose full path is longer than maxPath
// can be created below the probe folder. The caller removes the folder.
func (r *restorer) probeLongPath(dir string) bool {
	part := strings.Repeat("p", 50)
	cur := path.Join(dir, "long")
	for r.fullLen(cur) <= maxPath {
		if err := r.root.Mkdir(cur, 0o700); err != nil {
			return false
		}
		cur = path.Join(cur, part)
	}
	f, err := r.root.OpenFile(cur, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
	if err != nil {
		return false
	}
	return f.Close() == nil
}

// reportLongPaths names every planned path over maxPath characters, unless
// the probe showed that such paths work. It refuses none of them.
func (r *restorer) reportLongPaths(d *destDir) {
	if r.probe.LongPaths {
		return
	}
	for _, e := range d.entries {
		if n := r.fullLen(e.rel); n > maxPath {
			fmt.Fprintf(r.out, "long path: %s has %d characters, over %d; the destination may refuse it\n", Shown(e.rel), n, maxPath)
		}
		if e.folder {
			r.reportLongPaths(e.sub)
		}
	}
}

func (r *restorer) key(name string) string {
	switch {
	case r.probe.CaseInsensitive && r.probe.NormInsensitive:
		return names.CollisionKey([]byte(name))
	case r.probe.CaseInsensitive:
		return names.SimpleFold(name)
	case r.probe.NormInsensitive:
		return norm.NFC.String(name)
	}
	return name
}

// ---- plan ----

func (r *restorer) plan() (*destDir, error) {
	top := &destDir{}
	c := r.cat
	sel := c.Root
	if r.opt.Path != "" && r.opt.Path != "/" {
		sel = c.Lookup(r.opt.Path)
		if sel == nil {
			return nil, Fail(Usage, "--path %s names no entry at revision %d", r.opt.Path, c.At.Number)
		}
	}
	if sel.InSystem() && !r.opt.IncludeSystem {
		return nil, Fail(Usage, "%s is in the system area of the vault; add --include-system", sel.Path())
	}
	if r.opt.Version != 0 && sel.Folder {
		if r.opt.Path == "" {
			return nil, Fail(Usage, "--version needs --path to name one file")
		}
	} else if r.opt.Version != 0 {
		// Of several versions that one revision committed, the last is the one
		// that the revision left.
		var have []string
		for _, v := range sel.Versions {
			if v.Purged {
				continue
			}
			have = append(have, fmt.Sprint(v.Committed.Number))
			if v.Committed.Number == r.opt.Version {
				r.only = v
			}
		}
		if r.only == nil {
			return nil, Fail(Usage, "%s has no version from revision %d; it has versions from revisions %s", sel.Path(), r.opt.Version, strings.Join(have, ", "))
		}
	}
	// With a version, a folder that holds none of its files selects nothing.
	done := func() (*destDir, error) {
		if r.opt.Version != 0 && r.matched == 0 {
			return nil, Fail(Usage, "nothing in %s has a version from revision %d", sel.Path(), r.opt.Version)
		}
		return top, nil
	}
	if sel.InTrash() {
		// It lands where trash does, and needs the option as all of it.
		if !r.opt.IncludeTrash {
			return nil, Fail(Usage, "%s is in the trash; add --include-trash", sel.Path())
		}
		from := sel.Parent
		if sel.Trashed {
			from = sel.TrashParent
		}
		trash := &entry{stored: []byte(trashFolder), folder: true, synth: true, sub: &destDir{}}
		r.addTrashed(trash.sub, sel, from)
		top.entries = append(top.entries, trash)
		return done()
	}
	if sel.Root {
		for _, k := range sel.SortedChildren() {
			r.addNode(top, k)
		}
	} else {
		r.addNode(top, sel)
	}
	if r.only != nil {
		return done()
	}
	trash := &entry{stored: []byte(trashFolder), folder: true, synth: true, sub: &destDir{}}
	for _, id := range sortedNodeIDs(c) {
		n := c.Nodes[id]
		if !n.Trashed || n.Purged || n.Parent.InTrash() {
			continue // inside a trashed folder, it comes with that folder
		}
		if n.InSystem() && !r.opt.IncludeSystem || !isBelow(n.TrashParent, sel) {
			continue
		}
		if !r.opt.IncludeTrash {
			r.left++
			continue
		}
		r.addTrashed(trash.sub, n, n.TrashParent)
	}
	if len(trash.sub.entries) > 0 {
		top.entries = append(top.entries, trash)
	}
	return done()
}

// committed returns the version of a file that the revision of --version
// left, or nil.
func (r *restorer) committed(n *Node) *Version {
	for i := len(n.Versions) - 1; i >= 0; i-- {
		if v := n.Versions[i]; !v.Purged && v.Committed.Number == r.opt.Version {
			return v
		}
	}
	return nil
}

func sortedNodeIDs(c *Catalog) []wire.ID {
	var ids []wire.ID
	for id := range c.Nodes {
		ids = append(ids, id)
	}
	sort.Slice(ids, func(i, j int) bool { return bytes.Compare(ids[i][:], ids[j][:]) < 0 })
	return ids
}

func isBelow(n, anc *Node) bool {
	for q := n; q != nil; q = q.Parent {
		if q == anc {
			return true
		}
	}
	return false
}

// addTrashed adds a node of the trash and marks its entries with the folder
// that they came from.
func (r *restorer) addTrashed(d *destDir, n, from *Node) {
	before := len(d.entries)
	r.addNodeWith(d, n, from.Path())
	for _, e := range d.entries[before:] {
		if e.reason == "" {
			e.reason = "restored from trash"
		} else {
			e.reason += ", restored from trash"
		}
	}
}

func (r *restorer) addNode(d *destDir, n *Node) {
	if n.Trashed {
		return
	}
	r.addNodeWith(d, n, "")
}

func (r *restorer) addNodeWith(d *destDir, n *Node, origLoc string) {
	if n.System && !r.opt.IncludeSystem {
		return
	}
	if n.Folder {
		e := &entry{stored: n.Name, node: n, folder: true, sub: &destDir{}, mtime: n.MTime, hasMTime: n.HasMTime}
		if origLoc != "" {
			e.origPath = joinDisplay(origLoc, n.Name)
		}
		d.entries = append(d.entries, e)
		for _, k := range n.SortedChildren() {
			if k.Trashed && !n.InTrash() {
				continue // trashed separately; it shows up in Restored trash
			}
			r.addNodeWith(e.sub, k, "")
		}
		return
	}
	if r.opt.Version != 0 {
		v := r.committed(n)
		if v == nil {
			return
		}
		r.matched++
		if v == n.Current {
			d.entries = append(d.entries, r.fileEntry(n, v, n.Name, origLoc))
		} else {
			r.addRetained(d, n, v, origLoc)
		}
		return
	}
	if n.Current != nil {
		d.entries = append(d.entries, r.fileEntry(n, n.Current, n.Name, origLoc))
	}
	if !r.opt.CurrentOnly {
		for _, v := range n.Retained() {
			r.addRetained(d, n, v, origLoc)
		}
	}
}

func (r *restorer) addRetained(d *destDir, n *Node, v *Version, origLoc string) {
	name := []byte(names.RetainedName(string(n.Name), v.Committed.Number))
	e := r.fileEntry(n, v, name, origLoc)
	e.reason = fmt.Sprintf("retained version of revision %d", v.Committed.Number)
	if e.origPath == "" {
		e.origPath = n.Path()
	}
	d.entries = append(d.entries, e)
}

func joinDisplay(dir string, name []byte) string {
	if dir == "/" {
		return "/" + DisplayName(name)
	}
	return dir + "/" + DisplayName(name)
}

func (r *restorer) fileEntry(n *Node, v *Version, name []byte, origLoc string) *entry {
	e := &entry{stored: name, node: n, version: v}
	if origLoc != "" {
		e.origPath = joinDisplay(origLoc, n.Name)
	}
	return e
}

// ---- names ----

type existing struct {
	name string
	dir  bool
}

func (r *restorer) assign(d *destDir, isRoot bool) {
	assigned := map[string]bool{}
	exist := map[string]existing{}
	if isRoot {
		for _, n := range []string{journalDir, nameMapFile, salvageDir} {
			assigned[r.key(n)] = true
		}
		// The trash folder is an entry itself and gets its name first.
		if r.opt.IncludeTrash {
			assigned[r.key(trashFolder)] = true
		}
	}
	if f, err := r.openDir(d.rel); err == nil {
		list, _ := f.Readdir(-1)
		f.Close()
		for _, fi := range list {
			rel := path.Join(d.rel, fi.Name())
			if isRoot && (fi.Name() == journalDir || fi.Name() == nameMapFile) {
				continue
			}
			if strings.HasPrefix(fi.Name(), partialStart) {
				continue
			}
			if r.dirs[rel] && fi.IsDir() {
				continue
			}
			exist[r.key(fi.Name())] = existing{name: fi.Name(), dir: fi.IsDir() && fi.Mode()&fs.ModeSymlink == 0}
		}
	}
	sort.SliceStable(d.entries, func(i, j int) bool { return bytes.Compare(d.entries[i].stored, d.entries[j].stored) < 0 })
	var kept []*entry
	for _, e := range d.entries {
		disp := fmt.Sprintf("%q in /%s", DisplayName(e.stored), d.rel)
		if ok, why := names.Valid(e.stored); !ok {
			r.skip(fmt.Sprintf("%s: %s; the entry and its subtree are not restored", disp, why))
			continue
		}
		cand := string(e.stored)
		var reasons []string
		if r.probe.WindowsRules {
			if w := names.WindowsName(cand); w != cand {
				cand = w
				reasons = append(reasons, "breaks the destination rules")
			}
		}
		k := r.key(cand)
		ex, ok := exist[k]
		if e.synth {
			if ok && !ex.dir {
				r.skip(fmt.Sprintf("%s: an existing entry %q is in the way", disp, ex.name))
				continue
			}
			e.written, e.rel = cand, path.Join(d.rel, cand)
			kept = append(kept, e)
			continue
		}
		// What an earlier run wrote for this entry is not in its way.
		if ok && !r.mine(path.Join(d.rel, ex.name), e) {
			switch {
			case e.folder && ex.dir && ex.name == cand:
				// Merge into the existing folder of the same name.
			case r.opt.Collision == "keep-both":
				reasons = append(reasons, "collides with an existing entry")
				cand, k = r.free(cand, assigned, exist, d.rel, e)
			case r.opt.Collision == "overwrite" && !e.folder && !ex.dir && ex.name == cand:
				// Overwrite is checked again at write time.
			default:
				r.skip(fmt.Sprintf("%s: an existing entry %q is in the way (collision policy skip)", disp, ex.name))
				continue
			}
		}
		if assigned[k] {
			reasons = append(reasons, "collides with another restored name")
			cand, k = r.free(cand, assigned, exist, d.rel, e)
		}
		assigned[k] = true
		e.written = cand
		e.rel = path.Join(d.rel, cand)
		if cand != string(e.stored) || e.reason != "" {
			why := strings.Join(reasons, ", ")
			if e.reason != "" {
				if why != "" {
					why += ", "
				}
				why += e.reason
			}
			orig := e.stored
			if e.version != nil && e.node != nil && e.reason != "" && !e.synth {
				orig = e.node.Name
			}
			m := map[string]string{
				"originalName":       DisplayName(orig),
				"originalNameBase64": base64.StdEncoding.EncodeToString(orig),
				"writtenPath":        e.rel,
				"reason":             why,
			}
			if e.origPath != "" {
				m["originalPath"] = e.origPath
			}
			if !e.synth {
				r.nameMap = append(r.nameMap, m)
			}
		}
		kept = append(kept, e)
	}
	d.entries = kept
	for _, e := range d.entries {
		if e.folder {
			e.sub.rel = e.rel
			r.assign(e.sub, false)
		}
	}
}

func (r *restorer) free(cand string, assigned map[string]bool, exist map[string]existing, dir string, e *entry) (string, string) {
	for n := 1; ; n++ {
		c := names.WithSuffix(cand, n)
		k := r.key(c)
		ex, taken := exist[k]
		if !assigned[k] && (!taken || r.mine(path.Join(dir, ex.name), e)) {
			return c, k
		}
	}
}

func (r *restorer) skip(s string) {
	r.skipped = append(r.skipped, s)
	r.a.Report.Add(IncompleteRestore, "%s", s)
}

// ---- safe file system access ----

// checkNoLink makes sure that no component of rel is a symbolic link.
func (r *restorer) checkNoLink(rel string) error {
	if rel == "" || rel == "." {
		return nil
	}
	cur := ""
	for _, part := range strings.Split(rel, "/") {
		if part == "" || part == "." || part == ".." {
			return fmt.Errorf("refusing path component %q", part)
		}
		cur = path.Join(cur, part)
		fi, err := r.root.Lstat(cur)
		if err != nil {
			if errors.Is(err, fs.ErrNotExist) {
				return nil
			}
			return err
		}
		if fi.Mode()&fs.ModeSymlink != 0 {
			return fmt.Errorf("%s is a symbolic link in the output; it is never followed", cur)
		}
	}
	return nil
}

func (r *restorer) openDir(rel string) (*os.File, error) {
	if err := r.checkNoLink(rel); err != nil {
		return nil, err
	}
	if rel == "" {
		return r.root.Open(".")
	}
	return r.root.Open(rel)
}

// ---- write ----

func (r *restorer) write(d *destDir) {
	for _, e := range d.entries {
		if r.full != nil {
			return
		}
		if e.folder {
			if err := r.checkNoLink(e.rel); err != nil {
				r.skip(fmt.Sprintf("%s: %v", e.rel, err))
				continue
			}
			fi, err := r.root.Lstat(e.rel)
			switch {
			case err == nil && fi.IsDir():
			case err == nil:
				r.skip(fmt.Sprintf("%s: an existing entry is in the way", e.rel))
				continue
			default:
				if err := r.root.Mkdir(e.rel, 0o755); err != nil {
					r.writeFailed(e.rel, "cannot create the folder", err)
					continue
				}
				r.changes++
			}
			if !r.dirs[e.rel] {
				r.dirs[e.rel] = true
				r.log(journalLine{T: "dir", Path: e.rel})
			}
			r.write(e.sub)
			if e.hasMTime {
				t := time.Unix(0, e.mtime)
				_ = r.root.Chtimes(e.rel, t, t)
			}
			continue
		}
		r.writeFile(e)
	}
}

func (r *restorer) writeFile(e *entry) {
	v := e.version
	dir := path.Dir(e.rel)
	if dir == "." {
		dir = ""
	}
	if err := r.checkNoLink(e.rel); err != nil {
		r.skip(fmt.Sprintf("%s: %v", e.rel, err))
		return
	}
	m, err := r.a.LoadManifest(v)
	if err != nil {
		r.a.Report.Add(OutcomeOf(err), "%s: %v", e.rel, err)
		r.notRestored(e.rel)
		return
	}
	vhex := hex.EncodeToString(v.ID[:])
	// A sign of life for a long restore, on standard error.
	if time.Since(r.shown) > progressEvery {
		r.shown = time.Now()
		fmt.Fprintf(os.Stderr, "restore: %d files, %d of %d bytes; now %s\n", r.files, r.bytes, r.total, Shown(e.rel))
	}
	if fi, err := r.root.Lstat(e.rel); err == nil {
		if j, ok := r.done[e.rel]; ok && j.Version == vhex && fi.Mode().IsRegular() && uint64(fi.Size()) == m.Size && r.sameDigest(e.rel, m.FileDigest) {
			r.same++
			r.placed[e.rel] = true
			return
		}
		if r.mine(e.rel, e) && r.opt.Collision != "overwrite" {
			r.skip(fmt.Sprintf("%s: changed since it was restored; --collision overwrite replaces it", e.rel))
			return
		}
		if !(r.opt.Collision == "overwrite" && fi.Mode().IsRegular()) {
			r.skip(fmt.Sprintf("%s: an existing entry is in the way (collision policy %s)", e.rel, policyName(r.opt.Collision)))
			return
		}
	}
	partial := path.Join(dir, partialStart+vhex)
	f, ck, start, err := r.openPartial(partial, m)
	if err != nil {
		r.writeFailed(e.rel, "cannot write the partial file", err)
		return
	}
	fail := func(o Outcome, format string, args ...any) {
		f.Close()
		_ = r.root.Remove(partial)
		r.a.Report.Add(o, "%s: %s", e.rel, fmt.Sprintf(format, args...))
		r.notRestored(e.rel)
	}
	failWrite := func(what string, err error) {
		f.Close()
		_ = r.root.Remove(partial)
		r.writeFailed(e.rel, what, err)
	}
	for i := start; i < len(m.Segments); i++ {
		sr := r.a.FetchSegment(m, i, true)
		for _, p := range sr.Problems {
			fmt.Fprintf(r.out, "damaged copy: %s\n", Shown(p))
		}
		pt := sr.Plain
		if !sr.OK() {
			o, why := sr.Why()
			if o == InsufficientAccess {
				// The next run continues after the durable segments.
				f.Close()
				r.a.Report.Add(o, "%s: segment %d (object %x) %s", e.rel, i, m.Segments[i].Object, why)
				r.notRestored(e.rel)
				return
			}
			fail(o, "segment %d (object %x) %s", i, m.Segments[i].Object, why)
			if r.opt.Salvage {
				r.salvage(e, m)
			}
			return
		}
		if err := ck.Feed(pt); err != nil {
			fail(DamagedCiphertext, "%v", err)
			if r.opt.Salvage {
				r.salvage(e, m)
			}
			return
		}
		if _, err := f.Write(pt); err != nil {
			failWrite("cannot write", err)
			return
		}
		if err := f.Sync(); err != nil {
			failWrite("cannot sync", err)
			return
		}
		r.log(journalLine{T: "segment", Path: partial, Version: vhex, Segments: i + 1})
	}
	if err := ck.Finish(); err != nil {
		fail(DamagedCiphertext, "%v", err)
		if r.opt.Salvage {
			r.salvage(e, m)
		}
		return
	}
	if err := f.Sync(); err != nil {
		failWrite("cannot sync", err)
		return
	}
	f.Close()
	_ = r.root.Chmod(partial, 0o644)
	t := time.Unix(0, m.MTime)
	_ = r.root.Chtimes(partial, t, t)
	if err := r.placeNoReplace(partial, e.rel); err != nil {
		_ = r.root.Remove(partial)
		r.writeFailed(e.rel, "cannot rename the verified file into place", err)
		return
	}
	r.syncDir(dir)
	r.done[e.rel] = journalLine{T: "done", Path: e.rel, Version: vhex, Digest: hex.EncodeToString(m.FileDigest[:])}
	r.log(r.done[e.rel])
	r.placed[e.rel] = true
	r.changes++
	r.files++
	r.bytes += m.Size
}

func policyName(p string) string {
	if p == "" {
		return "skip"
	}
	return p
}

func (r *restorer) sameDigest(rel string, want wire.Digest) bool {
	f, err := r.root.OpenFile(rel, os.O_RDONLY|noFollow, 0)
	if err != nil {
		return false
	}
	defer f.Close()
	h := blake3.New(32, nil)
	if _, err := io.Copy(h, f); err != nil {
		return false
	}
	return bytes.Equal(h.Sum(nil), want[:])
}

// openPartial opens the private partial file of a version. When the
// journal records durable segments of it, the reader checks them and
// continues after them.
func (r *restorer) openPartial(partial string, m *Manifest) (*os.File, *Checker, int, error) {
	ck := NewChecker(m)
	if fi, err := r.root.Lstat(partial); err == nil {
		if !fi.Mode().IsRegular() {
			return nil, nil, 0, fmt.Errorf("%s exists and is not a regular file", partial)
		}
		if k := r.segs[partial]; k > 0 && k <= len(m.Segments) {
			f, err := r.root.OpenFile(partial, os.O_RDWR|noFollow, 0o600)
			if err == nil {
				var off int64
				good := 0
				for i := 0; i < k; i++ {
					buf := make([]byte, m.Segments[i].PtLen)
					if _, err := io.ReadFull(io.NewSectionReader(f, off, int64(len(buf))), buf); err != nil {
						break
					}
					if wire.Hash(buf) != m.Segments[i].PtDigest || ck.Feed(buf) != nil {
						break
					}
					off += int64(len(buf))
					good++
				}
				if good == k {
					if err := f.Truncate(off); err == nil {
						if _, err := f.Seek(off, io.SeekStart); err == nil {
							fmt.Fprintf(r.out, "resume: %s continues after %d durable segments\n", Shown(partial), k)
							return f, ck, k, nil
						}
					}
				}
				f.Close()
				ck = NewChecker(m)
			}
		}
		if err := r.root.Remove(partial); err != nil {
			return nil, nil, 0, err
		}
	}
	f, err := r.root.OpenFile(partial, os.O_RDWR|os.O_CREATE|os.O_EXCL|noFollow, 0o600)
	if err != nil {
		return nil, nil, 0, err
	}
	return f, ck, 0, nil
}

// placeNoReplace moves the verified partial file to its final name without
// replacing an existing entry, unless the overwrite policy allows it.
func (r *restorer) placeNoReplace(partial, final string) error {
	if r.opt.Collision == "overwrite" {
		if fi, err := r.root.Lstat(final); err == nil && fi.Mode().IsRegular() {
			return r.root.Rename(partial, final)
		}
	}
	if err := r.root.Link(partial, final); err == nil {
		return r.root.Remove(partial)
	} else if errors.Is(err, fs.ErrExist) {
		return err
	}
	// The volume has no hard links: check, then rename.
	if _, err := r.root.Lstat(final); err == nil {
		return fs.ErrExist
	}
	return r.root.Rename(partial, final)
}

func (r *restorer) syncDir(rel string) {
	if f, err := r.openDir(rel); err == nil {
		_ = f.Sync()
		f.Close()
	}
}

// salvage writes unauthenticated bytes to the salvage folder, named as
// unverified, never in place of the verified file.
func (r *restorer) salvage(e *entry, m *Manifest) {
	rel := path.Join(salvageDir, e.rel+".unverified")
	if err := r.checkNoLink(path.Dir(rel)); err != nil {
		return
	}
	if err := r.root.MkdirAll(path.Dir(rel), 0o755); err != nil {
		r.a.Report.Add(DestinationProblem, "cannot create the salvage folder: %v", err)
		return
	}
	f, err := r.root.OpenFile(rel, os.O_WRONLY|os.O_CREATE|os.O_TRUNC|noFollow, 0o600)
	if err != nil {
		r.a.Report.Add(DestinationProblem, "cannot write %s: %v", rel, err)
		return
	}
	defer f.Close()
	for i := range m.Segments {
		pt := r.a.FetchSegment(m, i, true).Plain
		if pt == nil {
			pt = r.a.SalvageSegment(m, i)
		}
		if uint64(len(pt)) < m.Segments[i].PtLen {
			pt = append(pt, make([]byte, m.Segments[i].PtLen-uint64(len(pt)))...)
		}
		_, _ = f.Write(pt[:m.Segments[i].PtLen])
	}
	_ = f.Sync()
	fmt.Fprintf(r.out, "salvage: unverified bytes of %s written to %s; they are NOT verified\n", Shown(e.rel), Shown(rel))
	r.changes++
}

// writeNameMap adds the mapped names of this run to the entries that earlier
// restores into the same output recorded.
func (r *restorer) writeNameMap() {
	old, err := r.readNameMap()
	if err != nil {
		if len(r.nameMap) > 0 {
			r.a.Report.Add(DestinationProblem, "%s is left as it is and the mapped names of this restore are not recorded: %v", nameMapFile, err)
		}
		return
	}
	merged := r.mergeNameMap(old)
	if len(old) == 0 && len(merged) == 0 || reflect.DeepEqual(old, merged) {
		return
	}
	data, err := json.MarshalIndent(map[string]any{"format": nameMapFormat, "entries": merged}, "", "  ")
	if err != nil {
		r.a.Report.Add(DestinationProblem, "cannot write the name map: %v", err)
		return
	}
	data = append(data, '\n')
	tmp := partialStart + "name-map"
	_ = r.root.Remove(tmp)
	f, err := r.root.OpenFile(tmp, os.O_WRONLY|os.O_CREATE|os.O_EXCL|noFollow, 0o644)
	if err != nil {
		r.a.Report.Add(DestinationProblem, "cannot write the name map: %v", err)
		return
	}
	_, err = f.Write(data)
	if err == nil {
		err = f.Sync()
	}
	f.Close()
	if err == nil {
		err = r.root.Rename(tmp, nameMapFile)
	}
	if err != nil {
		_ = r.root.Remove(tmp)
		r.a.Report.Add(DestinationProblem, "cannot write the name map: %v", err)
		return
	}
	r.syncDir("")
	r.changes++
}

// readNameMap returns the entries of the name map in the output, with every
// field that they have. An output without one gives none.
func (r *restorer) readNameMap() ([]map[string]any, error) {
	fi, err := r.root.Lstat(nameMapFile)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	if !fi.Mode().IsRegular() {
		return nil, errors.New("it is not a regular file")
	}
	raw, err := r.root.ReadFile(nameMapFile)
	if err != nil {
		return nil, err
	}
	var doc struct {
		Format  string           `json:"format"`
		Entries []map[string]any `json:"entries"`
	}
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.UseNumber()
	if err := dec.Decode(&doc); err != nil {
		return nil, fmt.Errorf("it is not a name map: %w", err)
	}
	if doc.Format != nameMapFormat {
		return nil, fmt.Errorf("it has the format %q, not %q", doc.Format, nameMapFormat)
	}
	return doc.Entries, nil
}

// mergeNameMap replaces the earlier entry of a written path and keeps the
// others in their order. An entry whose file this run did not write does not
// replace an earlier one, which still describes the file that is there. An
// earlier entry goes away when this run wrote its path under its own name.
func (r *restorer) mergeNameMap(old []map[string]any) []map[string]any {
	mine := map[string]map[string]any{}
	for _, m := range r.nameMap {
		e := map[string]any{}
		for k, v := range m {
			e[k] = v
		}
		mine[m["writtenPath"]] = e
	}
	var out []map[string]any
	had := map[string]bool{}
	for _, o := range old {
		p, _ := o["writtenPath"].(string)
		e := mine[p]
		switch {
		case e != nil && (r.placed[p] || r.dirs[p]):
			if !had[p] {
				out = append(out, e)
			}
		case e == nil && r.placed[p]:
		default:
			out = append(out, o)
		}
		had[p] = true
	}
	for _, m := range r.nameMap {
		if p := m["writtenPath"]; !had[p] {
			out = append(out, mine[p])
		}
	}
	return out
}
