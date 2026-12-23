package reader

import (
	"bytes"
	"encoding/binary"
	"errors"
	"fmt"
	"sort"

	"du-h/readers/go/internal/wire"
)

// SnapshotLine is the verification result of one snapshot record
// (section 17), as the line that inspect prints.
type SnapshotLine struct {
	Number uint64
	Digest wire.Digest
	Text   string
}

// VerifySnapshots checks every snapshot record against the replay of the
// selected history. A snapshot never changes the outcome: each is reported
// and, unless it matches, ignored.
func (a *Archive) VerifySnapshots(h *History) []SnapshotLine {
	var out []SnapshotLine
	for _, st := range a.RecordsOfType(wire.TypeSnapshot) {
		n, text, ok := a.verifySnapshot(h, st.Rec)
		if !ok {
			continue
		}
		out = append(out, SnapshotLine{Number: n, Digest: st.Rec.Digest, Text: text})
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].Number != out[j].Number {
			return out[i].Number < out[j].Number
		}
		return bytes.Compare(out[i].Digest[:], out[j].Digest[:]) < 0
	})
	return out
}

// verifySnapshot returns the revision number, the report line, and false
// when the record is not a usable snapshot at all.
func (a *Archive) verifySnapshot(h *History, rec *wire.Record) (uint64, string, bool) {
	where := fmt.Sprintf("snapshot record %x", rec.Digest[:8])
	body, err := wire.ParseBody(rec.Body)
	if err == nil {
		err = body.CheckKnown("snapshot", 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11)
	}
	var vault, device, scope wire.ID
	var number, created, epoch uint64
	var revDigest wire.Digest
	var entries []*wire.Body
	var mans [][]byte
	var image []byte
	if err == nil {
		var e [10]error
		vault, e[0] = body.ID(1)
		number, e[1] = body.U64(2)
		revDigest, e[2] = body.Digest(3)
		device, e[3] = body.ID(4)
		created, e[4] = body.U64(5)
		scope, e[5] = body.ID(6)
		epoch, e[6] = body.U64(7)
		entries, e[7] = body.BodyList(8)
		mans, e[8] = body.List(9)
		image, e[9] = body.Bytes(10)
		err = errors.Join(e[:]...)
	}
	if err != nil {
		var u *wire.UnsupportedError
		if errors.As(err, &u) {
			a.Report.Add(Unsupported, "%s: %v", where, err)
		} else {
			a.Notes = append(a.Notes, fmt.Sprintf("%s is malformed and ignored: %v", where, err))
		}
		return 0, "", false
	}
	if len(rec.Sigs) != 1 || !rec.VerifySig(0) {
		a.Notes = append(a.Notes, fmt.Sprintf("%s is damaged and ignored: its signature does not verify", where))
		return 0, "", false
	}
	if vault != a.Boot.VaultID {
		return 0, "", false
	}
	line := func(format string, args ...any) string {
		return fmt.Sprintf("snapshot of revision %d ", number) + fmt.Sprintf(format, args...)
	}

	if h.Start != nil {
		return number, line("is not applicable: the history starts at a snapshot"), true
	}

	// 1. The revision is on the selected history.
	var at *Revision
	for _, r := range h.Chain {
		if r.Number == number {
			at = r
		}
	}
	if at == nil {
		return number, line("is not applicable: revision %d is not in the verified history", number), true
	}
	if at.Digest != revDigest {
		return number, line("is not applicable: revision %d of the history has another digest", number), true
	}

	// 2. An owner device signed it.
	if at.Auth.SignerCaps(device, rec.Sigs[0].Key, number, created)&CapManage == 0 {
		return number, line("does not verify: it is not signed by an owner device"), true
	}

	// 3. The authority entries of revisions 1 to N, with their numbers.
	type entry struct {
		n   uint64
		raw []byte
	}
	var want []entry
	for _, r := range h.Chain {
		if r.Number > number {
			break
		}
		for _, raw := range r.authorityRaw {
			want = append(want, entry{r.Number, raw})
		}
	}
	same := len(want) == len(entries)
	for i := 0; same && i < len(entries); i++ {
		eb := entries[i]
		if eb.CheckKnown("snapshot authority entry", 1, 2) != nil {
			same = false
			break
		}
		n, e1 := eb.U64(1)
		raw, e2 := eb.Bytes(2)
		if e1 != nil || e2 != nil || n != want[i].n || !bytes.Equal(raw, want[i].raw) {
			same = false
		}
	}
	if !same {
		return number, line("does not verify: its authority entries are not those of the history"), true
	}

	// 4. The catalog key opens the image.
	cat, err := a.Replay(h, number)
	if err != nil {
		return number, line("cannot be opened: the history does not replay to revision %d: %v", number, err), true
	}
	key := a.catalogKeys[catKey{scope, epoch}]
	if key == nil {
		return number, line("cannot be opened: no key opens the catalog of access epoch %d", epoch), true
	}
	plain, err := ageDecrypt(image, key)
	if err != nil {
		return number, line("cannot be opened: the image: %v", err), true
	}

	// 5. The image is the replay, byte for byte.
	mine, digests := cat.Image()
	if !bytes.Equal(plain, mine) {
		return number, line("does not match the replay: the namespace image differs"), true
	}
	if len(digests) != len(mans) {
		return number, line("does not match the replay: the manifest list differs"), true
	}
	for i := range mans {
		if !bytes.Equal(mans[i], digests[i][:]) {
			return number, line("does not match the replay: the manifest list differs"), true
		}
	}
	return number, line("matches the replay"), true
}

// Image encodes the namespace image of section 17 from the replayed
// catalog, with the manifest digests that it names in ascending order.
func (c *Catalog) Image() ([]byte, []wire.Digest) {
	var live []*Node
	for _, n := range c.Nodes {
		if !n.Purged {
			live = append(live, n)
		}
	}
	sort.Slice(live, func(i, j int) bool { return bytes.Compare(live[i].ID[:], live[j].ID[:]) < 0 })
	seen := map[wire.Digest]bool{}
	var nodes [][]byte
	for _, n := range live {
		var b []byte
		b = wire.AppendField(b, 1, n.ID[:])
		kind := uint64(3)
		if n.Root {
			kind = 1
		} else if n.Folder {
			kind = 2
		}
		b = wire.AppendField(b, 2, wire.EncodeU64(kind))
		if !n.Root {
			b = wire.AppendField(b, 3, n.Parent.ID[:])
			b = wire.AppendField(b, 4, n.Name)
		}
		var flags uint64
		if n.System {
			flags = 1
		}
		b = wire.AppendField(b, 5, wire.EncodeU64(flags))
		if n.HasMTime {
			b = wire.AppendField(b, 6, binary.BigEndian.AppendUint64(nil, uint64(n.MTime)))
		}
		var vs [][]byte
		for _, v := range n.Versions {
			if v.Purged {
				continue
			}
			seen[v.Manifest] = true
			var vb []byte
			vb = wire.AppendField(vb, 1, v.ID[:])
			vb = wire.AppendField(vb, 2, v.Manifest[:])
			vb = wire.AppendField(vb, 3, wire.EncodeU64(v.Committed.Number))
			vs = append(vs, vb)
		}
		b = wire.AppendField(b, 7, wire.EncodeList(vs...))
		if n.Current != nil {
			b = wire.AppendField(b, 8, n.Current.ID[:])
		}
		if n.Trashed {
			var tb []byte
			tb = wire.AppendField(tb, 1, wire.EncodeU64(n.TrashedAt))
			tb = wire.AppendField(tb, 2, n.TrashParent.ID[:])
			b = wire.AppendField(b, 9, tb)
		}
		if n.HasPlace {
			b = wire.AppendField(b, 10, n.Placement)
		}
		nodes = append(nodes, b)
	}
	var digests []wire.Digest
	for d := range seen {
		digests = append(digests, d)
	}
	sort.Slice(digests, func(i, j int) bool { return bytes.Compare(digests[i][:], digests[j][:]) < 0 })
	return wire.AppendField(nil, 1, wire.EncodeList(nodes...)), digests
}
