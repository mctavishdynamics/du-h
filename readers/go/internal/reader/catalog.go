package reader

import (
	"bytes"
	"fmt"
	"sort"

	"du-h/readers/go/internal/wire"
)

// Node is a file or folder of the replayed catalog.
type Node struct {
	ID          wire.ID
	Folder      bool
	Root        bool
	Parent      *Node
	Name        []byte
	MTime       int64
	HasMTime    bool
	System      bool
	Children    []*Node
	Versions    []*Version // in commit order
	Current     *Version
	Trashed     bool
	TrashedAt   uint64
	TrashParent *Node // the parent when it was moved to trash
	Purged      bool
	Placement   []byte
	HasPlace    bool
}

// Version is one file version of the catalog.
type Version struct {
	ID        wire.ID
	Manifest  wire.Digest
	Committed *Revision // the revision whose operation created it
	Purged    bool
	Node      *Node
}

// Catalog is the replayed tree at one revision.
type Catalog struct {
	At        *Revision
	Root      *Node
	Nodes     map[wire.ID]*Node
	Versions  map[wire.ID]*Version
	Anomalies []string
}

// Replay applies the operations of the chain up to and including revision
// number upTo (0 = the head). With an error it still returns the tree of the
// last revision that applied, when a history is selected.
func (a *Archive) Replay(h *History, upTo uint64) (*Catalog, error) {
	if h.Selected == nil {
		return nil, Fail(Conflicting, "no history is selected")
	}
	c := &Catalog{Nodes: map[wire.ID]*Node{}, Versions: map[wire.ID]*Version{}}
	for _, r := range h.Chain {
		if upTo != 0 && r.Number > upTo {
			break
		}
		if r.BodyErr != nil {
			return c, Fail(WrongKey, "revision %d cannot be read with this kit: %v", r.Number, r.BodyErr)
		}
		if r.image != nil {
			of, err := catalogOfImage(r)
			if err != nil {
				return c, Fail(DamagedCiphertext, "the snapshot image: %v", err)
			}
			c = of
		}
		c.At = r
		for i, op := range r.Ops {
			if err := c.apply(r, op); err != nil {
				c.Anomalies = append(c.Anomalies, fmt.Sprintf("revision %d operation %d (kind %d) skipped: %v", r.Number, i, op.Kind, err))
			}
		}
	}
	if upTo != 0 && (c.At == nil || c.At.Number != upTo) {
		o := Usage
		if h.MaxNamed >= upTo {
			o = MissingRevision
		}
		return c, Fail(o, "revision %d is not in the verified history; the highest available revision is %d", upTo, h.Selected.Number)
	}
	if c.Root == nil {
		return c, Fail(MissingRevision, "the history creates no root")
	}
	return c, nil
}

func (c *Catalog) apply(r *Revision, op *Op) error {
	n := c.Nodes[op.Node]
	need := func(f bool, what string) error {
		if !f {
			return fmt.Errorf("lacks the %s", what)
		}
		return nil
	}
	folder := func(id wire.ID) (*Node, error) {
		p := c.Nodes[id]
		if p == nil || p.Purged {
			return nil, fmt.Errorf("names an unknown parent %x", id)
		}
		if !p.Folder {
			return nil, fmt.Errorf("names a parent that is a file")
		}
		return p, nil
	}
	switch op.Kind {
	case 1:
		if r.Number != 1 {
			return fmt.Errorf("creates a root outside revision 1")
		}
		if c.Root != nil || n != nil {
			return fmt.Errorf("creates a second root or reuses a node id")
		}
		root := &Node{ID: op.Node, Folder: true, Root: true, MTime: op.MTime, HasMTime: op.HasMTime}
		c.Root = root
		c.Nodes[op.Node] = root
	case 2, 3:
		if n != nil {
			return fmt.Errorf("reuses node id %x", op.Node)
		}
		if err := need(op.HasParent, "parent"); err != nil {
			return err
		}
		if err := need(op.HasName, "name"); err != nil {
			return err
		}
		p, err := folder(op.Parent)
		if err != nil {
			return err
		}
		nd := &Node{ID: op.Node, Folder: op.Kind == 2, Name: op.Name, MTime: op.MTime, HasMTime: op.HasMTime, System: op.Flags&1 != 0}
		if op.Kind == 3 {
			if err := need(op.HasVer && op.HasMan, "version and manifest"); err != nil {
				return err
			}
			if c.Versions[op.Version] != nil {
				return fmt.Errorf("reuses version id %x", op.Version)
			}
			v := &Version{ID: op.Version, Manifest: op.Manifest, Committed: r, Node: nd}
			nd.Versions = append(nd.Versions, v)
			nd.Current = v
			c.Versions[v.ID] = v
		}
		nd.Parent = p
		p.Children = append(p.Children, nd)
		c.Nodes[nd.ID] = nd
	default:
		if n == nil || n.Purged {
			return fmt.Errorf("names an unknown node %x", op.Node)
		}
		if n.Root {
			return fmt.Errorf("operates on the root")
		}
		switch op.Kind {
		case 4, 9:
			if n.Folder {
				return fmt.Errorf("adds a version to a folder")
			}
			if err := need(op.HasVer && op.HasMan, "version and manifest"); err != nil {
				return err
			}
			if op.Kind == 4 {
				if c.Versions[op.Version] != nil {
					return fmt.Errorf("reuses version id %x", op.Version)
				}
				v := &Version{ID: op.Version, Manifest: op.Manifest, Committed: r, Node: n}
				n.Versions = append(n.Versions, v)
				n.Current = v
				c.Versions[v.ID] = v
			} else {
				v := c.Versions[op.Version]
				if v == nil || v.Node != n || v.Purged {
					return fmt.Errorf("restores an unknown version %x", op.Version)
				}
				if v.Manifest != op.Manifest {
					return fmt.Errorf("restores version %x with another manifest", op.Version)
				}
				n.Current = v
			}
		case 5:
			if err := need(op.HasName, "name"); err != nil {
				return err
			}
			n.Name = op.Name
		case 6:
			if err := need(op.HasParent, "parent"); err != nil {
				return err
			}
			p, err := folder(op.Parent)
			if err != nil {
				return err
			}
			for q := p; q != nil; q = q.Parent {
				if q == n {
					return fmt.Errorf("makes a cycle")
				}
			}
			n.reparent(p)
		case 7:
			if n.Trashed {
				return fmt.Errorf("trashes a node in trash")
			}
			n.Trashed = true
			n.TrashedAt = r.Number
			n.TrashParent = n.Parent
		case 8:
			if !n.Trashed {
				return fmt.Errorf("restores a node that is not in trash")
			}
			p := n.TrashParent
			if op.HasParent {
				var err error
				if p, err = folder(op.Parent); err != nil {
					return err
				}
			}
			if p == nil || p.Purged {
				return fmt.Errorf("restores into a parent that is gone")
			}
			for q := p; q != nil; q = q.Parent {
				if q == n {
					return fmt.Errorf("makes a cycle")
				}
			}
			n.Trashed = false
			n.reparent(p)
		case 10:
			if op.HasVer {
				v := c.Versions[op.Version]
				if v == nil || v.Node != n {
					return fmt.Errorf("purges an unknown version %x", op.Version)
				}
				v.Purged = true
				if n.Current == v {
					n.Current = nil
				}
			} else {
				n.purge()
			}
		case 11:
			if !n.Folder {
				return fmt.Errorf("sets a placement policy on a file")
			}
			if err := need(op.HasPlace, "placement policy"); err != nil {
				return err
			}
			n.Placement = op.Placement
			n.HasPlace = true
		}
	}
	return nil
}

func (n *Node) reparent(p *Node) {
	if n.Parent != nil {
		kids := n.Parent.Children
		for i, k := range kids {
			if k == n {
				n.Parent.Children = append(kids[:i:i], kids[i+1:]...)
				break
			}
		}
	}
	n.Parent = p
	p.Children = append(p.Children, n)
}

func (n *Node) purge() {
	n.Purged = true
	for _, v := range n.Versions {
		v.Purged = true
	}
	n.Current = nil
	for _, k := range n.Children {
		k.purge()
	}
}

// InTrash reports whether the node or an ancestor is in trash.
func (n *Node) InTrash() bool {
	for q := n; q != nil; q = q.Parent {
		if q.Trashed {
			return true
		}
	}
	return false
}

// InSystem reports whether the node or a folder above it carries the mark of
// the reserved system area.
func (n *Node) InSystem() bool {
	for q := n; q != nil; q = q.Parent {
		if q.System {
			return true
		}
	}
	return false
}

// Retained returns the versions that are neither current nor purged.
func (n *Node) Retained() []*Version {
	var out []*Version
	for _, v := range n.Versions {
		if v != n.Current && !v.Purged {
			out = append(out, v)
		}
	}
	return out
}

// SortedChildren returns live children in stored name byte order.
func (n *Node) SortedChildren() []*Node {
	var out []*Node
	for _, k := range n.Children {
		if !k.Purged {
			out = append(out, k)
		}
	}
	sort.SliceStable(out, func(i, j int) bool {
		if c := bytes.Compare(out[i].Name, out[j].Name); c != 0 {
			return c < 0
		}
		return bytes.Compare(out[i].ID[:], out[j].ID[:]) < 0
	})
	return out
}

// Path returns the display path of a node.
func (n *Node) Path() string {
	if n.Root {
		return "/"
	}
	var parts []string
	for q := n; q != nil && !q.Root; q = q.Parent {
		parts = append([]string{DisplayName(q.Name)}, parts...)
	}
	s := ""
	for _, p := range parts {
		s += "/" + p
	}
	return s
}

// Lookup finds a node by a slash-separated path of exact names.
func (c *Catalog) Lookup(path string) *Node {
	n := c.Root
	for _, part := range splitPath(path) {
		var next *Node
		for _, k := range n.SortedChildren() {
			// A live entry comes before one in trash with its name.
			if string(k.Name) == part && (next == nil || next.Trashed && !k.Trashed) {
				next = k
			}
		}
		if next == nil {
			return nil
		}
		n = next
	}
	return n
}

func splitPath(p string) []string {
	var out []string
	cur := ""
	for i := 0; i < len(p); i++ {
		if p[i] == '/' {
			if cur != "" {
				out = append(out, cur)
			}
			cur = ""
			continue
		}
		cur += string(p[i])
	}
	if cur != "" {
		out = append(out, cur)
	}
	return out
}
