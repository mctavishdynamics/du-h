package reader

import (
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"unicode/utf8"

	"du-h/readers/go/internal/names"
	"du-h/readers/go/internal/wire"
)

// Common are the options every command takes.
type Common struct {
	KeyFile        string
	PassphraseFile string
	Sources        []string
	Branch         string
	Revision       uint64
	FromSnapshot   uint64
	Checkpoint     string
	IncludeSystem  bool
}

// Session is an opened, verified vault.
type Session struct {
	A   *Archive
	H   *History
	Out io.Writer
}

// OpenSession loads the kit, the sources and verifies the history. A nil
// session means a fatal outcome, already printed.
func OpenSession(c Common, out io.Writer) (*Session, Outcome) {
	kit, err := LoadKit(c.KeyFile, c.PassphraseFile)
	if err != nil {
		fmt.Fprintf(out, "error: %s\n", Shown(err.Error()))
		return nil, OutcomeOf(err)
	}
	a, err := Open(kit, c.Sources)
	if err != nil {
		kit.printLocations(out)
		fmt.Fprintf(out, "error: %s\n", Shown(err.Error()))
		return nil, OutcomeOf(err)
	}
	h, err := a.ChooseHistory(c.Branch, c.FromSnapshot)
	if err == nil && h.Start != nil && c.Revision != 0 && c.Revision < h.Start.Number {
		err = Fail(Usage, "the history starts at the snapshot of revision %d; --revision %d is before it", h.Start.Number, c.Revision)
	}
	if err != nil {
		fmt.Fprintf(out, "error: %s\n", Shown(err.Error()))
		return nil, OutcomeOf(err)
	}
	a.CheckFreshness(h, c.Checkpoint)
	return &Session{A: a, H: h, Out: out}, Complete
}

// printLocations lists where the kit says that the archive is.
func (k *Kit) printLocations(out io.Writer) {
	if len(k.LocationHints) == 0 {
		fmt.Fprintln(out, "the kit names no location of the archive")
		return
	}
	fmt.Fprintln(out, "locations of the archive at the time of the kit (they can be out of date):")
	for _, l := range k.LocationHints {
		fmt.Fprintf(out, "location in the kit: %s\n", Shown(l))
	}
}

// Finish prints notes and every outcome, and returns the exit outcome.
func (s *Session) Finish() Outcome {
	for _, n := range s.A.Notes {
		fmt.Fprintf(s.Out, "note: %s\n", Shown(n))
	}
	for _, l := range s.A.Report.Lines() {
		fmt.Fprintf(s.Out, "outcome: %s\n", Shown(l))
	}
	o := s.A.Report.Exit()
	fmt.Fprintf(s.Out, "result: %s (exit %d)\n", o.Name(), int(o))
	return o
}

func (s *Session) headLine() {
	h := s.H
	if h.Selected == nil {
		return
	}
	hd := h.Selected
	fmt.Fprintf(s.Out, "history: revision %d, digest %s, created %s\n", hd.Number, hex.EncodeToString(hd.Digest[:]), unixText(hd.CreatedAt))
	if len(h.Checkpoint) > 0 {
		for _, c := range h.Checkpoint {
			fmt.Fprintf(s.Out, "freshness: %s\n", c)
		}
		if !h.Fresh {
			fmt.Fprintf(s.Out, "freshness unverified: revision %d is the latest visible verified revision in the given sources\n", hd.Number)
		}
	} else {
		fmt.Fprintf(s.Out, "freshness unverified: revision %d is the latest visible verified revision in the given sources; no checkpoint proves that it is current\n", hd.Number)
	}
}

// Inspect reports roots, revisions, epochs, coverage, lag, gaps and forks.
func Inspect(c Common, out io.Writer) Outcome {
	s, o := OpenSession(c, out)
	if s == nil {
		return o
	}
	a, h := s.A, s.H
	b := a.Boot
	fmt.Fprintf(out, "vault: %s\n", hex.EncodeToString(b.VaultID[:]))
	fmt.Fprintf(out, "bootstrap: verified by the trust anchor %s of the kit; archive format %d; name key version %s; created %s\n",
		hex.EncodeToString(b.TrustAnchor[:]), b.FormatVersion, b.NameKey, unixText(b.CreatedAt))
	fmt.Fprintf(out, "kit: recovery epoch %d\n", a.Kit.RecoveryEpoch)
	a.Kit.printLocations(out)
	fmt.Fprintf(out, "revisions: %d records, %d verified, highest verified %d\n", len(h.All), len(h.Verified), h.MaxNumber)
	if h.Selected != nil {
		au := h.Selected.Auth
		var eps []uint64
		for e := range au.Pins {
			eps = append(eps, e)
		}
		sort.Slice(eps, func(i, j int) bool { return eps[i] < eps[j] })
		for _, e := range eps {
			fmt.Fprintf(out, "recovery epoch %d: %s\n", e, au.Pins[e])
		}
		fmt.Fprintf(out, "grants: %d; witness keys: %d", len(au.Grants), len(au.Witnesses))
		if au.HasPolicy {
			fmt.Fprintf(out, "; witness policy t=%d m=%d", au.PolicyT, au.PolicyM)
		}
		fmt.Fprintln(out)
	}
	for _, hd := range h.Heads {
		state := "branch head"
		if by := h.Abandoned[hd.Digest]; by != nil {
			state = fmt.Sprintf("abandoned by a continuation in revision %d (%s)", by.Number, by.short())
		} else if hd == h.Selected {
			state = "selected branch head"
		}
		fmt.Fprintf(out, "head: revision %d digest %s: %s\n", hd.Number, hex.EncodeToString(hd.Digest[:]), state)
	}
	onChain := map[wire.Digest]uint64{}
	for _, r := range h.Chain {
		onChain[r.Digest] = r.Number
	}
	for _, src := range a.Sources {
		var best uint64
		held := 0
		for d := range src.Revisions {
			if n, ok := onChain[d]; ok {
				held++
				if n > best {
					best = n
				}
			}
		}
		line := fmt.Sprintf("root %s: bootstrap %v, %d records, %d of %d revisions of the history", src.Path, yesNo(src.HasBootstrap), src.Listed, held, len(h.Chain))
		if h.Selected != nil {
			switch {
			case held == 0:
				line += ", holds no revision of the history"
			case best < h.Selected.Number:
				lag := h.Selected.Number - best
				unit := "revisions"
				if lag == 1 {
					unit = "revision"
				}
				line += fmt.Sprintf(", head %d, lags by %d %s", best, lag, unit)
			default:
				line += fmt.Sprintf(", head %d, current with the highest verified head", best)
			}
		}
		fmt.Fprintln(out, line)
	}
	if h.Selected != nil {
		for _, sr := range h.Selected.rootsOnChain(h) {
			fmt.Fprintf(out, "storage root: %x %s %s\n", sr.Target, Shown(sr.Kind), Shown(sr.Hint))
		}
	}
	for k, n := range a.Ignored {
		fmt.Fprintf(out, "ignored: %d %s records (not needed for recovery in version 1)\n", n, k)
	}
	if h.Selected != nil {
		for _, sl := range a.VerifySnapshots(h) {
			fmt.Fprintf(out, "%s (%x)\n", sl.Text, sl.Digest[:6])
		}
	}
	s.headLine()
	return s.Finish()
}

func (r *Revision) rootsOnChain(h *History) []StorageRoot {
	var out []StorageRoot
	for _, x := range h.Chain {
		out = append(out, x.Roots...)
	}
	return out
}

func yesNo(b bool) string {
	if b {
		return "yes"
	}
	return "no"
}

// DisplayName shows a stored name as text; invalid UTF-8 bytes are escaped.
func DisplayName(b []byte) string {
	if utf8.Valid(b) && !strings.ContainsAny(string(b), "\x00") {
		return string(b)
	}
	var sb strings.Builder
	for len(b) > 0 {
		r, n := utf8.DecodeRune(b)
		if (r == utf8.RuneError && n == 1) || r == 0 {
			fmt.Fprintf(&sb, `\x%02x`, b[0])
		} else {
			sb.WriteRune(r)
		}
		b = b[n:]
	}
	return sb.String()
}

func (s *Session) catalog(c Common) *Catalog {
	if s.H.Selected == nil {
		return nil
	}
	cat, err := s.A.Replay(s.H, c.Revision)
	if err != nil {
		s.A.Report.AddErr(err)
		return nil
	}
	switch n := len(cat.Anomalies); n {
	case 0:
	case 1:
		fmt.Fprintln(s.Out, "1 catalog operation breaks a rule and was skipped")
	default:
		fmt.Fprintf(s.Out, "%d catalog operations break a rule and were skipped\n", n)
	}
	for _, an := range cat.Anomalies {
		s.A.Notes = append(s.A.Notes, "anomaly: "+an)
	}
	return cat
}

// List prints the catalog at the selected head or revision.
func List(c Common, out io.Writer) Outcome {
	s, o := OpenSession(c, out)
	if s == nil {
		return o
	}
	s.headLine()
	cat := s.catalog(c)
	if cat != nil {
		fmt.Fprintf(out, "catalog at revision %d:\n", cat.At.Number)
		s.listNode(cat.Root, c, false)
		fmt.Fprintln(out, "trash:")
		for _, id := range sortedNodeIDs(cat) {
			n := cat.Nodes[id]
			if n.Trashed && !n.Purged && !n.Parent.InTrash() && (c.IncludeSystem || !n.System) {
				s.listNode(n, c, true)
			}
		}
	}
	return s.Finish()
}

func (s *Session) listNode(n *Node, c Common, trash bool) {
	if !n.Root {
		if n.System && !c.IncludeSystem {
			return
		}
		mark := ""
		if ok, why := names.Valid(n.Name); !ok {
			mark = " [invalid name: " + why + "; not restorable]"
		}
		if trash && n.Trashed {
			mark += fmt.Sprintf(" [in trash since revision %d, from %s]", n.TrashedAt, Shown(n.TrashParent.Path()))
		}
		if n.System {
			mark += " [system]"
		}
		if n.Folder {
			fmt.Fprintf(s.Out, "folder  %s%s\n", Shown(n.Path()), mark)
		} else {
			cur := "no current version"
			if n.Current != nil {
				cur = s.versionText(n.Current)
			}
			fmt.Fprintf(s.Out, "file    %s  %s%s\n", Shown(n.Path()), cur, mark)
			for _, v := range n.Retained() {
				fmt.Fprintf(s.Out, "  retained %s\n", s.versionText(v))
			}
		}
	}
	for _, k := range n.SortedChildren() {
		if k.Trashed && !trash {
			continue
		}
		s.listNode(k, c, trash)
	}
}

func (s *Session) versionText(v *Version) string {
	size := "size unknown"
	if m, err := s.A.LoadManifest(v); err == nil {
		size = fmt.Sprintf("%d bytes", m.Size)
	} else {
		size = "manifest unavailable: " + err.Error()
	}
	return fmt.Sprintf("version %s, revision %d, %s", hex.EncodeToString(v.ID[:8]), v.Committed.Number, size)
}

// Verify checks every object of the selected versions.
func Verify(c Common, path string, full bool, out io.Writer) Outcome {
	s, o := OpenSession(c, out)
	if s == nil {
		return o
	}
	s.headLine()
	cat := s.catalog(c)
	if cat != nil {
		sel := cat.Root
		if path != "" && path != "/" {
			if sel = cat.Lookup(path); sel == nil {
				s.A.Report.Add(Usage, "--path %s names no entry", path)
			}
		}
		if sel != nil {
			var vs []*Version
			collectVersions(sel, c.IncludeSystem, &vs)
			var okV, objs, missing, damaged, unreadable int
			for _, v := range vs {
				good := true
				m, err := s.A.LoadManifest(v)
				if err != nil {
					s.A.Report.Add(OutcomeOf(err), "%s: %v", v.Node.Path(), err)
					continue
				}
				ck := NewChecker(m)
				for i := range m.Segments {
					sr := s.A.FetchSegment(m, i, full)
					for _, p := range sr.Problems {
						fmt.Fprintf(out, "damaged copy: %s\n", Shown(p))
					}
					if !sr.OK() {
						good = false
						o, why := sr.Why()
						switch o {
						case InsufficientAccess:
							unreadable++
						case MissingObjects:
							missing++
						default:
							damaged++
						}
						s.A.Report.Add(o, "%s version %x: segment %d %s", v.Node.Path(), v.ID[:8], i, why)
						break
					}
					objs++
					if full {
						if err := ck.Feed(sr.Plain); err != nil {
							good = false
							damaged++
							s.A.Report.Add(DamagedCiphertext, "%s version %x: %v", v.Node.Path(), v.ID[:8], err)
							break
						}
					}
				}
				if good && full {
					if err := ck.Finish(); err != nil {
						good = false
						damaged++
						s.A.Report.Add(DamagedCiphertext, "%s version %x: %v", v.Node.Path(), v.ID[:8], err)
					}
				}
				if good {
					okV++
				}
			}
			mode := "objects exist and match their digests"
			if full {
				mode = "every byte read and checked against the window index and whole-file digests"
			}
			fmt.Fprintf(out, "verify: %d of %d versions verified (%s); %d objects verified, %d missing, %d damaged, %d unreadable\n", okV, len(vs), mode, objs, missing, damaged, unreadable)
		}
	}
	return s.Finish()
}

func collectVersions(n *Node, sys bool, out *[]*Version) {
	if n.Purged || (n.System && !sys) {
		return
	}
	for _, v := range n.Versions {
		if !v.Purged {
			*out = append(*out, v)
		}
	}
	for _, k := range n.SortedChildren() {
		collectVersions(k, sys, out)
	}
}

// Restore runs the restore command.
func RestoreCmd(c Common, opt RestoreOptions, out io.Writer) Outcome {
	s, o := OpenSession(c, out)
	if s == nil {
		return o
	}
	s.headLine()
	if s.H.Selected == nil {
		fmt.Fprintln(out, "restore: stopped before writing anything; no single history was selected")
		return s.Finish()
	}
	if s.A.Report.Has(WrongKey) {
		return s.Finish()
	}
	cat := s.catalog(c)
	if cat != nil && !s.A.Report.Has(Usage) {
		opt.IncludeSystem = c.IncludeSystem
		s.A.Restore(cat, opt, out)
	}
	return s.Finish()
}

// ExportCatalog writes the recovered catalog, without content, to a file.
func ExportCatalog(c Common, output string, out io.Writer) Outcome {
	s, o := OpenSession(c, out)
	if s == nil {
		return o
	}
	s.headLine()
	cat := s.catalog(c)
	if cat != nil {
		type ver struct {
			ID       string  `json:"versionId"`
			Manifest string  `json:"manifestDigest"`
			Revision uint64  `json:"committedRevision"`
			Current  bool    `json:"current"`
			Size     *uint64 `json:"size,omitempty"`
			MTime    *int64  `json:"mtimeNanos,omitempty"`
		}
		type node struct {
			ID         string `json:"nodeId"`
			Kind       string `json:"kind"`
			Parent     string `json:"parentId,omitempty"`
			Name       string `json:"name,omitempty"`
			NameBase64 string `json:"nameBase64,omitempty"`
			System     bool   `json:"system,omitempty"`
			Trashed    bool   `json:"trashed,omitempty"`
			TrashedAt  uint64 `json:"trashedAtRevision,omitempty"`
			Versions   []ver  `json:"versions,omitempty"`
		}
		var nodes []node
		for _, id := range sortedNodeIDs(cat) {
			n := cat.Nodes[id]
			if n.Purged {
				continue
			}
			nd := node{ID: hex.EncodeToString(n.ID[:]), Kind: "file", System: n.System, Trashed: n.Trashed, TrashedAt: n.TrashedAt}
			if n.Folder {
				nd.Kind = "folder"
			}
			if n.Root {
				nd.Kind = "root"
			}
			if n.Parent != nil {
				nd.Parent = hex.EncodeToString(n.Parent.ID[:])
			}
			if !n.Root {
				nd.Name = DisplayName(n.Name)
				nd.NameBase64 = base64.StdEncoding.EncodeToString(n.Name)
			}
			for _, v := range n.Versions {
				if v.Purged {
					continue
				}
				vv := ver{ID: hex.EncodeToString(v.ID[:]), Manifest: hex.EncodeToString(v.Manifest[:]), Revision: v.Committed.Number, Current: v == n.Current}
				if m, err := s.A.LoadManifest(v); err == nil {
					size, mt := m.Size, m.MTime
					vv.Size, vv.MTime = &size, &mt
				}
				nd.Versions = append(nd.Versions, vv)
			}
			nodes = append(nodes, nd)
		}
		doc := map[string]any{
			"format":         "drive-catalog-export/1",
			"vaultId":        hex.EncodeToString(s.A.Boot.VaultID[:]),
			"revision":       cat.At.Number,
			"revisionDigest": hex.EncodeToString(cat.At.Digest[:]),
			"freshness":      "latest visible verified revision in the given sources",
			"nodes":          nodes,
		}
		data, _ := json.MarshalIndent(doc, "", "  ")
		if err := writeSynced(output, append(data, '\n')); err != nil {
			s.A.Report.Add(DestinationProblem, "cannot write %s: %v", output, err)
		} else {
			fmt.Fprintf(out, "export-catalog: %d nodes written to %s\n", len(nodes), output)
		}
	}
	return s.Finish()
}

func writeSynced(path string, data []byte) error {
	dir := filepath.Dir(path)
	f, err := os.CreateTemp(dir, ".drive-export-*")
	if err != nil {
		return err
	}
	tmp := f.Name()
	if _, err = f.Write(data); err == nil {
		err = f.Sync()
	}
	if cerr := f.Close(); err == nil {
		err = cerr
	}
	if err == nil {
		err = os.Rename(tmp, path)
	}
	if err != nil {
		os.Remove(tmp)
		return err
	}
	if d, err := os.Open(dir); err == nil {
		_ = d.Sync()
		d.Close()
	}
	return nil
}
