package reader

import (
	"bytes"
	"errors"
	"fmt"
	"sort"

	"filippo.io/age"

	"du-h/readers/go/internal/wire"
)

// This file starts a history at a snapshot (section 17.1), for a vault that
// lost one of the revisions before it.

// ChooseHistory verifies the history from the bootstrap, or from the
// snapshot of the revision that the owner named.
func (a *Archive) ChooseHistory(branch string, from uint64) (*History, error) {
	if from == 0 {
		h := a.VerifyHistory(branch, nil)
		if err := a.checkKit(h); err != nil {
			return nil, err
		}
		if h.Selected != nil || len(h.Remaining) == 0 && len(h.Heads) == 0 {
			a.offerSnapshots(h)
		}
		return h, nil
	}
	// The findings of the broken history count only when it stays in use.
	report, notes := a.Report, a.Notes
	a.Report = Report{}
	for o, l := range report.found {
		for _, m := range l {
			a.Report.Add(o, "%s", m)
		}
	}
	h := a.VerifyHistory("", nil)
	if h.Selected == nil && len(h.Heads) > 0 {
		return nil, Fail(Usage, "the history forks, and a snapshot does not resolve a fork; select a branch without --from-snapshot")
	}
	start, err := a.snapshotStart(h, from)
	if err != nil {
		return nil, err
	}
	a.Report, a.Notes = report, notes
	h = a.VerifyHistory(branch, start)
	if err := a.checkKit(h); err != nil {
		return nil, err
	}
	a.Report.Add(MissingRevision, "restored from the snapshot of revision %d; history incomplete", from)
	return h, nil
}

func headOf(h *History) uint64 {
	if h.Selected == nil {
		return 0
	}
	return h.Selected.Number
}

// offerSnapshots names each snapshot above the head that can be a start.
func (a *Archive) offerSnapshots(h *History) {
	numbers := map[uint64]bool{}
	for _, st := range a.RecordsOfType(wire.TypeSnapshot) {
		if body, err := wire.ParseBody(st.Rec.Body); err == nil {
			if n, err := body.U64(2); err == nil && n > headOf(h) {
				numbers[n] = true
			}
		}
	}
	var order []uint64
	for n := range numbers {
		order = append(order, n)
	}
	sort.Slice(order, func(i, j int) bool { return order[i] < order[j] })
	for _, n := range order {
		if _, err := a.snapshotStart(h, n); err == nil {
			a.Report.Add(MissingRevision, "the history verifies to revision %d only, but an owner device signed a snapshot of revision %d; --from-snapshot %d starts there", headOf(h), n, n)
		}
	}
}

// snapshotStart finds the usable snapshot of revision n.
func (a *Archive) snapshotStart(h *History, n uint64) (*Revision, error) {
	if n <= headOf(h) {
		return nil, Fail(Usage, "the history verifies to revision %d and needs no snapshot; --revision %d shows that state", headOf(h), n)
	}
	var found *Revision
	var why error
	for _, st := range a.RecordsOfType(wire.TypeSnapshot) {
		body, err := wire.ParseBody(st.Rec.Body)
		if err != nil {
			continue
		}
		if vault, err := body.ID(1); err != nil || vault != a.Boot.VaultID {
			continue
		}
		if number, err := body.U64(2); err != nil || number != n {
			continue
		}
		start, err := a.startOf(h, st.Rec, body, n)
		switch {
		case err != nil:
			why = err
		case found == nil:
			found = start
		case found.Digest != start.Digest || !bytes.Equal(found.image, start.image):
			return nil, Fail(Conflicting, "owner devices signed different snapshots of revision %d", n)
		}
	}
	switch {
	case found != nil:
		return found, nil
	case why != nil:
		return nil, Fail(DamagedCiphertext, "the snapshot of revision %d cannot be used: %v", n, why)
	}
	return nil, Fail(Usage, "the sources hold no snapshot of revision %d", n)
}

// startOf checks one snapshot by the five rules and returns the revision
// that it stands for.
func (a *Archive) startOf(h *History, rec *wire.Record, body *wire.Body, n uint64) (*Revision, error) {
	if err := body.CheckKnown("snapshot", 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11); err != nil {
		return nil, err
	}
	digest, e1 := body.Digest(3)
	device, e2 := body.ID(4)
	created, e3 := body.U64(5)
	scope, e4 := body.ID(6)
	epoch, e5 := body.U64(7)
	entries, e6 := body.BodyList(8)
	manifests, e7 := body.List(9)
	sealed, e8 := body.Bytes(10)
	if err := errors.Join(e1, e2, e3, e4, e5, e6, e7, e8); err != nil {
		return nil, err
	}

	// Rule 1: records of the revision itself, where they are left.
	seen, same := false, false
	for _, r := range h.All {
		if r.ParseErr == nil && r.VaultID == a.Boot.VaultID && r.Number == n && len(r.St.Rec.Sigs) == 1 && r.St.Rec.VerifySig(0) {
			seen = true
			same = same || r.Digest == digest
		}
	}
	if seen && !same {
		return nil, fmt.Errorf("the record of revision %d has another digest", n)
	}

	// Rule 2: the authority, from the trust anchor on.
	au := &Authority{
		Owner:  a.Boot.TrustAnchor,
		Pins:   map[uint64]string{a.Boot.RecoveryEpoch: a.Boot.Recipient},
		Grants: map[wire.ID]*Grant{},
	}
	var prefix [][]byte // entries that the verified history must have too
	at := uint64(1)
	for i, e := range entries {
		if err := e.CheckKnown("snapshot authority entry", 1, 2); err != nil {
			return nil, err
		}
		number, err := e.U64(1)
		if err != nil {
			return nil, err
		}
		raw, err := e.Bytes(2)
		if err != nil {
			return nil, err
		}
		entry, err := e.Nested(2)
		if err != nil {
			return nil, err
		}
		if number < at || number > n || i == 0 && number != 1 {
			return nil, errors.New("its authority entries do not run from revision 1 in order")
		}
		at = number
		if err := a.applyAuthority(au, entry, number); err != nil {
			return nil, fmt.Errorf("authority entry %d: %w", i, err)
		}
		if i == 0 {
			if len(au.GrantOrder) != 1 || au.Grants[au.GrantOrder[0]].Scope != scope {
				return nil, errors.New("its first authority entry is not a grant for its scope")
			}
			au.VaultScope = scope
		}
		if number <= headOf(h) {
			prefix = append(prefix, raw)
		}
	}
	if len(entries) == 0 {
		return nil, errors.New("it has no authority entries")
	}
	var want [][]byte
	for _, r := range h.Chain {
		want = append(want, r.authorityRaw...)
	}
	if len(want) != len(prefix) {
		return nil, errors.New("its authority entries are not those of the verified revisions")
	}
	for i := range want {
		if !bytes.Equal(want[i], prefix[i]) {
			return nil, errors.New("its authority entries are not those of the verified revisions")
		}
	}

	// Rule 3: the signer.
	if len(rec.Sigs) != 1 || !rec.VerifySig(0) {
		return nil, errors.New("its signature does not verify")
	}
	if au.SignerCaps(device, rec.Sigs[0].Key, n, created)&CapManage == 0 {
		return nil, errors.New("no owner device signed it")
	}

	// Rule 4: the key.
	image, key := a.openImage(h, body, scope, epoch, sealed)
	if key == nil {
		return nil, errors.New("no key that this kit gives opens its image")
	}

	// Rule 5: the image.
	start := &Revision{Digest: digest, VaultID: a.Boot.VaultID, Number: n, Signer: device, Scope: scope, AccessEpoch: epoch, CreatedAt: created, Verified: true, Auth: au, image: image}
	cat, err := catalogOfImage(start)
	if err != nil {
		return nil, fmt.Errorf("its image is not sound: %w", err)
	}
	again, named := cat.Image()
	if !bytes.Equal(again, image) {
		return nil, errors.New("its image is not in the one form that the format allows")
	}
	if len(named) != len(manifests) {
		return nil, errors.New("its manifest list is not that of the image")
	}
	for i := range named {
		if !bytes.Equal(named[i][:], manifests[i]) {
			return nil, errors.New("its manifest list is not that of the image")
		}
	}
	a.catalogKeys[catKey{scope, epoch}] = key
	return start, nil
}

// openImage tries the envelopes that can hold the catalog key.
func (a *Archive) openImage(h *History, body *wire.Body, scope wire.ID, epoch uint64, sealed []byte) ([]byte, age.Identity) {
	var envs []*wire.Body
	if body.Has(11) {
		if env, err := body.Nested(11); err == nil {
			envs = append(envs, env)
		}
	}
	for _, r := range h.All {
		if r.ParseErr != nil {
			continue
		}
		for _, ce := range r.catEnvelopes {
			s, e1 := ce.ID(1)
			ep, e2 := ce.U64(2)
			env, e3 := ce.Nested(3)
			if errors.Join(e1, e2, e3) == nil && s == scope && ep == epoch {
				envs = append(envs, env)
			}
		}
	}
	for _, l := range a.envelopes {
		for _, er := range l {
			if env, err := er.Nested(3); err == nil {
				envs = append(envs, env)
			}
		}
	}
	for _, env := range envs {
		key, err := a.openEnvelope(env)
		if err != nil {
			continue
		}
		if image, err := ageDecrypt(sealed, key); err == nil {
			return image, key
		}
	}
	return nil, nil
}

// catalogOfImage builds the tree that the image of a start describes.
func catalogOfImage(start *Revision) (*Catalog, error) {
	body, err := wire.ParseBody(start.image)
	if err != nil {
		return nil, err
	}
	if err := body.CheckKnown("snapshot image", 1); err != nil {
		return nil, err
	}
	items, err := body.BodyList(1)
	if err != nil {
		return nil, err
	}
	c := &Catalog{At: start, Nodes: map[wire.ID]*Node{}, Versions: map[wire.ID]*Version{}}
	commits := map[uint64]*Revision{}
	parents := map[*Node]wire.ID{}
	origins := map[*Node]wire.ID{}
	for _, it := range items {
		if err := it.CheckKnown("snapshot node", 1, 2, 3, 4, 5, 6, 7, 8, 9, 10); err != nil {
			return nil, err
		}
		id, e1 := it.ID(1)
		kind, e2 := it.U64(2)
		flags, e3 := it.U64(5)
		versions, e4 := it.BodyList(7)
		if err := errors.Join(e1, e2, e3, e4); err != nil {
			return nil, err
		}
		if c.Nodes[id] != nil {
			return nil, fmt.Errorf("node %x is there twice", id)
		}
		n := &Node{ID: id, Root: kind == 1, Folder: kind != 3, System: flags&1 != 0}
		c.Nodes[id] = n
		switch kind {
		case 1:
			if c.Root != nil {
				return nil, errors.New("there are two roots")
			}
			c.Root = n
		case 2, 3:
			p, e1 := it.ID(3)
			name, e2 := it.Bytes(4)
			if err := errors.Join(e1, e2); err != nil {
				return nil, err
			}
			parents[n], n.Name = p, name
		default:
			return nil, fmt.Errorf("node kind %d is unknown", kind)
		}
		if it.Has(6) {
			if n.MTime, err = it.I64(6); err != nil {
				return nil, err
			}
			n.HasMTime = true
		}
		for _, vb := range versions {
			if err := vb.CheckKnown("snapshot version", 1, 2, 3); err != nil {
				return nil, err
			}
			vid, e1 := vb.ID(1)
			man, e2 := vb.Digest(2)
			num, e3 := vb.U64(3)
			if err := errors.Join(e1, e2, e3); err != nil {
				return nil, err
			}
			if num == 0 || num > start.Number || c.Versions[vid] != nil {
				return nil, fmt.Errorf("version %x cannot come from a history", vid)
			}
			if commits[num] == nil {
				// The time stays 0: that of the revision may be lost.
				commits[num] = &Revision{Number: num, Auth: start.Auth}
			}
			v := &Version{ID: vid, Manifest: man, Committed: commits[num], Node: n}
			c.Versions[vid] = v
			n.Versions = append(n.Versions, v)
		}
		if it.Has(8) {
			cur, err := it.ID(8)
			if err != nil {
				return nil, err
			}
			if v := c.Versions[cur]; v != nil && v.Node == n {
				n.Current = v
			} else {
				return nil, fmt.Errorf("the current version of node %x is not one of its versions", id)
			}
		}
		if it.Has(9) {
			tb, err := it.Nested(9)
			if err != nil {
				return nil, err
			}
			if err := tb.CheckKnown("snapshot trash", 1, 2); err != nil {
				return nil, err
			}
			since, e1 := tb.U64(1)
			from, e2 := tb.ID(2)
			if err := errors.Join(e1, e2); err != nil {
				return nil, err
			}
			if since == 0 || since > start.Number {
				return nil, fmt.Errorf("node %x is in trash since revision %d", id, since)
			}
			n.Trashed, n.TrashedAt, origins[n] = true, since, from
		}
		if it.Has(10) {
			if n.Placement, err = it.Bytes(10); err != nil {
				return nil, err
			}
			n.HasPlace = true
		}
	}
	if c.Root == nil {
		return nil, errors.New("there is no root")
	}
	for n, id := range parents {
		p := c.Nodes[id]
		if p == nil || !p.Folder {
			return nil, fmt.Errorf("node %x has no folder", n.ID)
		}
		n.Parent = p
		p.Children = append(p.Children, n)
	}
	// Whatever a walk from the root does not meet hangs in a cycle.
	met, work := 0, []*Node{c.Root}
	for len(work) > 0 {
		n := work[len(work)-1]
		work = append(work[:len(work)-1], n.Children...)
		met++
	}
	if met != len(c.Nodes) {
		return nil, errors.New("folders hold each other in a cycle")
	}
	for n, id := range origins {
		if n.TrashParent = c.Nodes[id]; n.TrashParent == nil {
			// It was purged later; only its id is left.
			n.TrashParent = &Node{ID: id, Folder: true, Purged: true, Name: []byte("(a purged folder)")}
		}
	}
	return c, nil
}
