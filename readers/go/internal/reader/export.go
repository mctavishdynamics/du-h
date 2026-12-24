package reader

import (
	"encoding/base64"
	"encoding/hex"
	"fmt"
	"strings"
	"unicode/utf8"
)

// The document of the catalog export, drive-catalog-export/1. Every field is
// always present; one without a value is null.
type exportDoc struct {
	Format     string       `json:"format"`
	VaultID    string       `json:"vaultId"`
	Revision   uint64       `json:"revision"`
	HeadDigest *string      `json:"headDigest"`
	Freshness  string       `json:"freshness"`
	RootID     *string      `json:"rootId"`
	Nodes      []exportNode `json:"nodes"`
}

type exportNode struct {
	NodeID     string          `json:"nodeId"`
	Kind       string          `json:"kind"`
	ParentID   string          `json:"parentId"`
	NameBase64 string          `json:"nameBase64"`
	Name       string          `json:"name"`
	Path       string          `json:"path"`
	MTimeNs    *int64          `json:"mtimeNs"`
	Trashed    *exportTrash    `json:"trashed"`
	Purged     bool            `json:"purged"`
	Versions   []exportVersion `json:"versions"`
}

type exportTrash struct {
	Revision       uint64 `json:"revision"`
	OriginalParent string `json:"originalParent"`
}

type exportVersion struct {
	VersionID      string  `json:"versionId"`
	ManifestDigest string  `json:"manifestDigest"`
	Revision       uint64  `json:"revision"`
	Current        bool    `json:"current"`
	Purged         bool    `json:"purged"`
	Size           *uint64 `json:"size"`
	FileDigest     *string `json:"fileDigest"`
	MTimeNs        *int64  `json:"mtimeNs"`
}

// exportDocument builds the export of a catalog. The root is named, but is no
// node of the list; the system area is left out unless it is asked for.
func (s *Session) exportDocument(cat *Catalog, system bool) *exportDoc {
	doc := &exportDoc{
		Format:    "drive-catalog-export/1",
		VaultID:   hex.EncodeToString(s.A.Boot.VaultID[:]),
		Freshness: s.freshness(),
		Nodes:     []exportNode{},
	}
	if cat.At != nil {
		doc.Revision = cat.At.Number
	}
	if hd := s.H.Selected; hd != nil {
		d := hex.EncodeToString(hd.Digest[:])
		doc.HeadDigest = &d
	}
	if cat.Root != nil {
		id := hex.EncodeToString(cat.Root.ID[:])
		doc.RootID = &id
	}
	for _, id := range sortedNodeIDs(cat) {
		n := cat.Nodes[id]
		if n.Root || n.InSystem() && !system {
			continue
		}
		nd := exportNode{
			NodeID:     hex.EncodeToString(n.ID[:]),
			Kind:       "file",
			ParentID:   hex.EncodeToString(n.Parent.ID[:]),
			NameBase64: base64.StdEncoding.EncodeToString(n.Name),
			Name:       lossyText(n.Name),
			Path:       exportPath(n),
			Purged:     n.Purged,
			Versions:   []exportVersion{},
		}
		if n.Folder {
			nd.Kind = "folder"
		}
		if n.HasMTime {
			nd.MTimeNs = &n.MTime
		}
		if n.Trashed {
			nd.Trashed = &exportTrash{Revision: n.TrashedAt, OriginalParent: hex.EncodeToString(n.TrashParent.ID[:])}
		}
		for _, v := range n.Versions {
			ev := exportVersion{
				VersionID:      hex.EncodeToString(v.ID[:]),
				ManifestDigest: hex.EncodeToString(v.Manifest[:]),
				Revision:       v.Committed.Number,
				Current:        v == n.Current,
				Purged:         v.Purged,
			}
			if m, err := s.A.LoadManifest(v); err == nil {
				d := hex.EncodeToString(m.FileDigest[:])
				ev.Size, ev.FileDigest, ev.MTimeNs = &m.Size, &d, &m.MTime
			}
			nd.Versions = append(nd.Versions, ev)
		}
		doc.Nodes = append(doc.Nodes, nd)
	}
	return doc
}

// freshness is the freshness statement of the reader in one line.
func (s *Session) freshness() string {
	hd := s.H.Selected
	if hd == nil {
		return "freshness unverified: there is no single verified head"
	}
	latest := fmt.Sprintf("freshness unverified: revision %d is the latest visible verified revision in the given sources", hd.Number)
	switch {
	case s.H.Fresh:
		return strings.Join(s.H.Checkpoint, "; ")
	case len(s.H.Checkpoint) > 0:
		return strings.Join(s.H.Checkpoint, "; ") + "; " + latest
	}
	return latest + "; no checkpoint proves that it is current"
}

func exportPath(n *Node) string {
	p := ""
	for q := n; q != nil && !q.Root; q = q.Parent {
		p = "/" + lossyText(q.Name) + p
	}
	return p
}

// lossyText shows name bytes as text: each maximal subpart of an ill-formed
// sequence, as the Unicode standard defines it, becomes one U+FFFD.
func lossyText(b []byte) string {
	var sb strings.Builder
	for len(b) > 0 {
		r, n := utf8.DecodeRune(b)
		if r == utf8.RuneError && n == 1 {
			n = illFormedLen(b)
		}
		sb.WriteRune(r)
		b = b[n:]
	}
	return sb.String()
}

// illFormedLen is the length of the maximal subpart at the start of b, which
// does not start with a well-formed sequence.
func illFormedLen(b []byte) int {
	lo, hi, want := byte(0x80), byte(0xBF), 0
	switch c := b[0]; {
	case c >= 0xC2 && c <= 0xDF:
		want = 1
	case c >= 0xE0 && c <= 0xEF:
		want = 2
		if c == 0xE0 {
			lo = 0xA0
		} else if c == 0xED {
			hi = 0x9F
		}
	case c >= 0xF0 && c <= 0xF4:
		want = 3
		if c == 0xF0 {
			lo = 0x90
		} else if c == 0xF4 {
			hi = 0x8F
		}
	}
	n := 1
	for ; n <= want && n < len(b) && b[n] >= lo && b[n] <= hi; n++ {
		lo, hi = 0x80, 0xBF
	}
	return n
}
