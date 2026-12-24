package reader

import (
	"bytes"
	"errors"
	"fmt"
	"hash"
	"io/fs"

	"filippo.io/age"
	"lukechampine.com/blake3"

	"du-h/readers/go/internal/wire"
)

// Algorithms is the algorithm identifier of version 1.
const Algorithms = "age-v1-x25519;ed25519;blake3"

// EmptyDigest is BLAKE3 of empty input.
var EmptyDigest = wire.Hash(nil)

// SegRef is a public segment entry of a manifest.
type SegRef struct {
	Object   wire.ID
	CtLen    uint64
	CtDigest wire.Digest
	PtLen    uint64
	PtDigest wire.Digest
}

// Manifest is a verified version manifest (section 8).
type Manifest struct {
	Digest      wire.Digest
	VersionID   wire.ID
	Segments    []SegRef
	Size        uint64
	FileDigest  wire.Digest
	Window      uint64
	Index       []byte
	MTime       int64
	ContentType string
	key         age.Identity
}

// LoadManifest finds, authenticates and opens the manifest of a version.
func (a *Archive) LoadManifest(v *Version) (*Manifest, error) {
	st := a.Records[v.Manifest]
	if st == nil {
		// A manifest record of this version with another digest is a
		// damaged copy, not a missing one.
		for _, o := range a.RecordsOfType(wire.TypeManifest) {
			if b, err := wire.ParseBody(o.Rec.Body); err == nil {
				if id, err := b.ID(2); err == nil && id == v.ID {
					return nil, Fail(DamagedCiphertext, "the manifest of version %x exists but its digest differs from the one the revision binds", v.ID[:8])
				}
			}
		}
		return nil, Fail(MissingObjects, "the manifest %x of version %x is in no source", v.Manifest[:8], v.ID[:8])
	}
	bad := func(format string, args ...any) error {
		return Fail(DamagedCiphertext, "the manifest of version %x is invalid: %s", v.ID[:8], fmt.Sprintf(format, args...))
	}
	rec := st.Rec
	if rec.Type != wire.TypeManifest {
		return nil, bad("it is a %s record", wire.TypeName(rec.Type))
	}
	body, err := wire.ParseBody(rec.Body)
	if err != nil {
		return nil, bad("%v", err)
	}
	if !signed(rec) {
		return nil, bad("its signature does not verify")
	}
	if err := body.CheckKnown("version manifest", 1, 2, 3, 4, 5, 6, 7, 8, 9, 10); err != nil {
		return nil, Fail(Unsupported, "%v", err)
	}
	m := &Manifest{Digest: v.Manifest}
	var errs []error
	var e error
	vid, e := body.ID(1)
	errs = append(errs, e)
	m.VersionID, e = body.ID(2)
	errs = append(errs, e)
	signer, e := body.ID(3)
	errs = append(errs, e)
	scope, e := body.ID(4)
	errs = append(errs, e)
	_, e = body.U64(5)
	errs = append(errs, e)
	_, e = body.U64(6)
	errs = append(errs, e)
	segs, e := body.BodyList(7)
	errs = append(errs, e)
	envs, e := body.BodyList(8)
	errs = append(errs, e)
	alg, e := body.Text(9)
	errs = append(errs, e)
	secret, e := body.Bytes(10)
	errs = append(errs, e)
	if err := errors.Join(errs...); err != nil {
		return nil, bad("%v", err)
	}
	if alg != Algorithms {
		return nil, Fail(Unsupported, "the manifest of version %x names algorithms %q; this reader knows %q", v.ID[:8], alg, Algorithms)
	}
	if vid != a.Boot.VaultID || m.VersionID != v.ID {
		return nil, bad("it names another vault or version")
	}
	cr := v.Committed
	if scope != cr.Auth.VaultScope {
		return nil, bad("it is not in the vault scope")
	}
	if len(rec.Sigs) != 1 || !rec.VerifySig(0) {
		return nil, bad("its signature does not verify")
	}
	if cr.Auth.SignerCaps(signer, rec.Sigs[0].Key, cr.Number, cr.CreatedAt)&CapContribute == 0 {
		return nil, bad("its signer held no contribute grant at revision %d", cr.Number)
	}
	for _, sb := range segs {
		if err := sb.CheckKnown("segment entry", 1, 2, 3); err != nil {
			return nil, Fail(Unsupported, "%v", err)
		}
		var s SegRef
		var e1, e2, e3 error
		s.Object, e1 = sb.ID(1)
		s.CtLen, e2 = sb.U64(2)
		s.CtDigest, e3 = sb.Digest(3)
		if err := errors.Join(e1, e2, e3); err != nil {
			return nil, bad("%v", err)
		}
		m.Segments = append(m.Segments, s)
	}
	// The version key.
	for _, env := range envs {
		if id, err := a.openEnvelope(env); err == nil {
			m.key = id
			break
		} else {
			var u *wire.UnsupportedError
			if errors.As(err, &u) {
				return nil, Fail(Unsupported, "%v", err)
			}
		}
	}
	if m.key == nil {
		for _, er := range a.envelopes[v.Manifest] {
			if env, err := er.Nested(3); err == nil {
				// Such a record can hold a wrong key (section 10).
				if id, err := a.openEnvelope(env); err == nil {
					if _, err := ageDecrypt(secret, id); err == nil {
						m.key = id
						break
					}
				}
			}
		}
	}
	if m.key == nil {
		return nil, Fail(WrongKey, "no key of this kit opens the version key of version %x", v.ID[:8])
	}
	pt, err := ageDecrypt(secret, m.key)
	if err != nil {
		return nil, bad("its secret part does not decrypt: %v", err)
	}
	sec, err := wire.ParseBody(pt)
	if err != nil {
		return nil, bad("its secret part is malformed: %v", err)
	}
	if err := sec.CheckKnown("manifest secret part", 1, 2, 3, 4, 5, 6, 7); err != nil {
		return nil, Fail(Unsupported, "%v", err)
	}
	errs = errs[:0]
	plain, e := sec.BodyList(1)
	errs = append(errs, e)
	m.Size, e = sec.U64(2)
	errs = append(errs, e)
	m.FileDigest, e = sec.Digest(3)
	errs = append(errs, e)
	m.Window, e = sec.U64(4)
	errs = append(errs, e)
	m.Index, e = sec.Bytes(5)
	errs = append(errs, e)
	m.MTime, e = sec.I64(6)
	errs = append(errs, e)
	m.ContentType, e = sec.Text(7)
	errs = append(errs, e)
	if err := errors.Join(errs...); err != nil {
		return nil, bad("%v", err)
	}
	if len(plain) != len(m.Segments) {
		return nil, bad("the public and secret segment lists differ in length")
	}
	var total uint64
	for i, pb := range plain {
		if err := pb.CheckKnown("secret segment entry", 1, 2); err != nil {
			return nil, Fail(Unsupported, "%v", err)
		}
		l, e1 := pb.U64(1)
		d, e2 := pb.Digest(2)
		if err := errors.Join(e1, e2); err != nil {
			return nil, bad("%v", err)
		}
		if l > wire.MaxSegmentText {
			return nil, bad("segment %d holds %d bytes, more than 32 MiB", i, l)
		}
		if l == 0 && m.Size != 0 {
			return nil, bad("segment %d of a non-empty file is empty", i)
		}
		if m.Segments[i].CtLen > uint64(17+wire.MaxSegmentBody) {
			return nil, bad("segment %d ciphertext length %d exceeds the bound", i, m.Segments[i].CtLen)
		}
		m.Segments[i].PtLen, m.Segments[i].PtDigest = l, d
		total += l
	}
	if total != m.Size {
		return nil, bad("the segment lengths add up to %d, not the size %d", total, m.Size)
	}
	if m.Size == 0 && (len(m.Segments) != 0 || m.FileDigest != EmptyDigest) {
		return nil, bad("an empty file has segments or a digest other than that of empty input")
	}
	if m.Window < 4096 || m.Window > 16<<20 || m.Window&(m.Window-1) != 0 {
		return nil, bad("window size %d is not a power of two from 4096 to 16 MiB", m.Window)
	}
	windows := (m.Size + m.Window - 1) / m.Window
	if uint64(len(m.Index)) != 32*windows {
		return nil, bad("the window index has %d bytes, want %d", len(m.Index), 32*windows)
	}
	return m, nil
}

// SegmentRead is the result of reading one segment from the sources.
type SegmentRead struct {
	Plain    []byte
	Source   int      // the source of the authentic copy, or -1
	Missing  bool     // no source holds the object
	Problems []string // damaged copies, per replica

	// Copies that could not be read. They may be good.
	Unreadable []string
}

// Why returns the outcome and the reason when there is no authentic copy.
// An object is damaged only when every copy was read and fails.
func (s *SegmentRead) Why() (Outcome, string) {
	switch {
	case len(s.Unreadable) > 0:
		return InsufficientAccess, "could not be read (" + s.Unreadable[0] + "); run the same command again"
	case s.Missing:
		return MissingObjects, "is in no source"
	}
	return DamagedCiphertext, "fails authentication in every source"
}

// OK reports whether an authentic copy was found.
func (s *SegmentRead) OK() bool { return s.Source >= 0 }

// FetchSegment reads segment i from the first source that holds an
// authentic copy. Without decrypt it checks only the ciphertext length and
// digest. Damaged copies seen before the good one are listed.
func (a *Archive) FetchSegment(m *Manifest, i int, decrypt bool) *SegmentRead {
	s := m.Segments[i]
	res := &SegmentRead{Source: -1, Missing: true}
	for _, src := range a.Sources {
		raw, err := a.ReadObject(src.Index, s.Object)
		if err != nil {
			if !errors.Is(err, fs.ErrNotExist) {
				res.Missing = false
				res.Unreadable = append(res.Unreadable, fmt.Sprintf("%s: %v", src.Path, err))
			}
			continue
		}
		res.Missing = false
		if uint64(len(raw)) != s.CtLen {
			res.Problems = append(res.Problems, fmt.Sprintf("%s: object %x has %d bytes, the manifest says %d", src.Path, s.Object, len(raw), s.CtLen))
			continue
		}
		if wire.Hash(raw) != s.CtDigest {
			res.Problems = append(res.Problems, fmt.Sprintf("%s: object %x does not match its ciphertext digest", src.Path, s.Object))
			continue
		}
		if decrypt {
			pt, err := a.openSegment(m, i, raw)
			if err != nil {
				res.Problems = append(res.Problems, fmt.Sprintf("%s: object %x: %v", src.Path, s.Object, err))
				continue
			}
			res.Plain = pt
		}
		res.Source = src.Index
		return res
	}
	return res
}

func (a *Archive) openSegment(m *Manifest, i int, raw []byte) ([]byte, error) {
	s := m.Segments[i]
	rec, err := wire.ParseRecord(raw)
	if err != nil {
		return nil, err
	}
	if rec.Type != wire.TypeSegment || len(rec.Sigs) != 0 {
		return nil, fmt.Errorf("is not an unsigned segment record")
	}
	pt, err := ageDecrypt(rec.Body, m.key)
	if err != nil {
		return nil, fmt.Errorf("does not decrypt with the version key: %v", err)
	}
	if uint64(len(pt)) != s.PtLen || wire.Hash(pt) != s.PtDigest {
		return nil, fmt.Errorf("plaintext does not match the manifest")
	}
	return pt, nil
}

// SalvageSegment returns whatever plaintext the first readable copy of a
// segment yields, unauthenticated, for salvage mode.
func (a *Archive) SalvageSegment(m *Manifest, i int) []byte {
	s := m.Segments[i]
	for _, src := range a.Sources {
		raw, err := a.ReadObject(src.Index, s.Object)
		if err != nil || len(raw) < 17 {
			continue
		}
		body := raw[16:]
		if l := int(uint32(raw[12])<<24 | uint32(raw[13])<<16 | uint32(raw[14])<<8 | uint32(raw[15])); l <= len(body) {
			body = body[:l]
		}
		rd, err := age.Decrypt(bytes.NewReader(body), m.key)
		if err != nil {
			continue
		}
		var out bytes.Buffer
		_, _ = out.ReadFrom(rd)
		if out.Len() > 0 {
			return out.Bytes()
		}
	}
	return nil
}

// Checker verifies the window hash index and the whole-file digest of a
// stream of plaintext.
type Checker struct {
	m      *Manifest
	whole  hash.Hash
	win    hash.Hash
	inWin  uint64
	winIdx int
	total  uint64
	err    error
}

// NewChecker starts a check of a version's plaintext.
func NewChecker(m *Manifest) *Checker {
	return &Checker{m: m, whole: blake3.New(32, nil), win: blake3.New(32, nil)}
}

// Feed adds plaintext and checks each completed window.
func (c *Checker) Feed(p []byte) error {
	if c.err != nil {
		return c.err
	}
	c.whole.Write(p)
	c.total += uint64(len(p))
	for len(p) > 0 {
		n := c.m.Window - c.inWin
		if uint64(len(p)) < n {
			n = uint64(len(p))
		}
		c.win.Write(p[:n])
		c.inWin += n
		p = p[n:]
		if c.inWin == c.m.Window {
			if err := c.closeWindow(); err != nil {
				return err
			}
		}
	}
	return nil
}

func (c *Checker) closeWindow() error {
	want := c.m.Index[c.winIdx*32 : c.winIdx*32+32]
	if !bytes.Equal(c.win.Sum(nil), want) {
		c.err = fmt.Errorf("window %d does not match the window hash index", c.winIdx)
		return c.err
	}
	c.winIdx++
	c.win.Reset()
	c.inWin = 0
	return nil
}

// Finish checks the last window and the whole-file digest.
func (c *Checker) Finish() error {
	if c.err != nil {
		return c.err
	}
	if c.inWin > 0 {
		if err := c.closeWindow(); err != nil {
			return err
		}
	}
	if c.total != c.m.Size {
		return fmt.Errorf("the plaintext has %d bytes, the manifest says %d", c.total, c.m.Size)
	}
	if !bytes.Equal(c.whole.Sum(nil), c.m.FileDigest[:]) {
		return fmt.Errorf("the whole-file digest does not match the manifest")
	}
	return nil
}
