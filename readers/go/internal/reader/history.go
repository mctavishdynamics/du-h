package reader

import (
	"bytes"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"sort"
	"strings"

	"filippo.io/age"

	"du-h/readers/go/internal/wire"
)

// Capability bits of section 6.1.
const (
	CapRead       = 1
	CapContribute = 2
	CapManage     = 4
	CapDerive     = 8
	CapVerify     = 16
	capAll        = 31
)

// Authority kinds of section 6.1.
var authorityKinds = map[uint64]string{
	1: "grant", 2: "revocation", 3: "recovery-pin", 4: "successor-owner-key", 5: "witness-key", 6: "witness-policy",
}

// Grant is one device grant.
type Grant struct {
	ID          wire.ID
	Device      wire.ID
	Key         wire.Digest
	Recipient   string
	Scope       wire.ID
	Caps        uint64
	AccessEpoch uint64
	ExpiryRev   uint64
	ExpiryTime  uint64
	RecordedAt  uint64
	RevokedAt   uint64
}

// Authority is the authority state after a revision.
type Authority struct {
	Owner      wire.Digest
	Pins       map[uint64]string
	Grants     map[wire.ID]*Grant
	GrantOrder []wire.ID
	Witnesses  []wire.Digest
	PolicyM    uint64
	PolicyT    uint64
	HasPolicy  bool
	VaultScope wire.ID
	Epoch      uint64 // the access epoch of the revision
}

func (au *Authority) clone() *Authority {
	c := *au
	c.Pins = map[uint64]string{}
	for k, v := range au.Pins {
		c.Pins[k] = v
	}
	c.Grants = map[wire.ID]*Grant{}
	for k, v := range au.Grants {
		g := *v
		c.Grants[k] = &g
	}
	c.GrantOrder = append([]wire.ID(nil), au.GrantOrder...)
	c.Witnesses = append([]wire.Digest(nil), au.Witnesses...)
	return &c
}

// SignerCaps returns the capabilities that a device with a key holds for a
// record at revision number n with a creation time.
func (au *Authority) SignerCaps(device wire.ID, key wire.Digest, n, at uint64) uint64 {
	var caps uint64
	for _, id := range au.GrantOrder {
		g := au.Grants[id]
		if g.Device != device || g.Key != key || g.Scope != au.VaultScope {
			continue
		}
		if g.RecordedAt > n {
			continue
		}
		if g.RevokedAt != 0 && n > g.RevokedAt {
			continue
		}
		if g.ExpiryRev != 0 && n > g.ExpiryRev {
			continue
		}
		if g.ExpiryTime != 0 && at > g.ExpiryTime {
			continue
		}
		caps |= g.Caps
	}
	return caps
}

func (au *Authority) isWitness(k wire.Digest) bool {
	for _, w := range au.Witnesses {
		if w == k {
			return true
		}
	}
	return false
}

// Revision is a parsed catalog revision header with its place in the tree.
type Revision struct {
	St            *Stored
	Digest        wire.Digest
	VaultID       wire.ID
	ID            wire.ID
	Number        uint64
	Pred          wire.Digest
	Signer        wire.ID
	Scope         wire.ID
	AccessEpoch   uint64
	RecoveryEpoch uint64
	Manifests     []wire.Digest
	authority     []*wire.Body
	authorityRaw  [][]byte // the exact bytes of each authority entry
	catEnvelopes  []*wire.Body
	HasCont       bool
	ContNumber    uint64
	ContDigest    wire.Digest
	CreatedAt     uint64
	encBody       []byte

	ParseErr error // header could not be decoded

	Verified bool
	Invalid  string // why it failed, when it had a verified parent
	Parent   *Revision
	Children []*Revision
	Auth     *Authority // authority after this revision
	Ops      []*Op
	Roots    []StorageRoot
	BodyErr  error // the body could not be decrypted
}

// StorageRoot is a storage root entry of the revision body.
type StorageRoot struct {
	Target wire.ID
	Kind   string
	Hint   string
}

// Op is one decoded operation of a revision body.
type Op struct {
	Kind      uint64
	Node      wire.ID
	Parent    wire.ID
	HasParent bool
	Name      []byte
	HasName   bool
	Version   wire.ID
	HasVer    bool
	Manifest  wire.Digest
	HasMan    bool
	MTime     int64
	HasMTime  bool
	Flags     uint64
	Placement []byte
	HasPlace  bool
}

func (r *Revision) short() string { return hex.EncodeToString(r.Digest[:8]) }

func parseRevision(st *Stored) *Revision {
	r := &Revision{St: st, Digest: st.Rec.Digest}
	body, err := wire.ParseBody(st.Rec.Body)
	if err != nil {
		r.ParseErr = err
		return r
	}
	if err := body.CheckKnown("catalog revision", 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16); err != nil {
		r.ParseErr = err
		return r
	}
	var errs []error
	add := func(e error) { errs = append(errs, e) }
	var e error
	r.VaultID, e = body.ID(1)
	add(e)
	r.ID, e = body.ID(2)
	add(e)
	r.Number, e = body.U64(3)
	add(e)
	r.Pred, e = body.Digest(4)
	add(e)
	ops, e := body.List(5)
	add(e)
	for _, o := range ops {
		if len(o) != 16 {
			add(wire.Malformed("operation id of %d bytes", len(o)))
		}
	}
	_, e = body.ID(6)
	add(e)
	r.Signer, e = body.ID(7)
	add(e)
	r.Scope, e = body.ID(8)
	add(e)
	r.AccessEpoch, e = body.U64(9)
	add(e)
	r.RecoveryEpoch, e = body.U64(10)
	add(e)
	mans, e := body.List(11)
	add(e)
	for _, m := range mans {
		if len(m) != 32 {
			add(wire.Malformed("manifest digest of %d bytes", len(m)))
			continue
		}
		r.Manifests = append(r.Manifests, wire.Digest(m))
	}
	r.authority, e = body.BodyList(12)
	add(e)
	r.authorityRaw, e = body.List(12)
	add(e)
	r.catEnvelopes, e = body.BodyList(13)
	add(e)
	if body.Has(14) {
		c, e := body.Nested(14)
		add(e)
		if e == nil {
			if e = c.CheckKnown("continuation", 1, 2); e != nil {
				add(e)
			} else {
				r.HasCont = true
				r.ContNumber, e = c.U64(1)
				add(e)
				r.ContDigest, e = c.Digest(2)
				add(e)
			}
		}
	}
	r.CreatedAt, e = body.U64(15)
	add(e)
	r.encBody, e = body.Bytes(16)
	add(e)
	if r.Number == 0 && len(errs) == 0 {
		add(wire.Malformed("revision number 0"))
	}
	r.ParseErr = errors.Join(errs...)
	return r
}

// History is the verified history tree.
type History struct {
	All        []*Revision
	Verified   []*Revision
	Heads      []*Revision
	Abandoned  map[wire.Digest]*Revision // head digest -> revision that abandoned it
	Remaining  []*Revision
	Selected   *Revision // selected head, nil on an unresolved fork
	Chain      []*Revision
	MaxNumber  uint64
	Gaps       []string
	Checkpoint []string
	Fresh      bool
	WrongKit   bool // the kit does not open this vault; nothing is left to read
}

// VerifyHistory builds and verifies the revision tree (section 7).
func (a *Archive) VerifyHistory(branch string) *History {
	h := &History{Abandoned: map[wire.Digest]*Revision{}}
	byPred := map[wire.Digest][]*Revision{}
	for _, st := range a.RecordsOfType(wire.TypeRevision) {
		r := parseRevision(st)
		h.All = append(h.All, r)
		if r.ParseErr != nil {
			var u *wire.UnsupportedError
			if errors.As(r.ParseErr, &u) {
				a.Report.Add(Unsupported, "revision record %s: %v", r.short(), r.ParseErr)
			} else {
				a.Notes = append(a.Notes, fmt.Sprintf("revision record %s is malformed: %v", r.short(), r.ParseErr))
			}
			continue
		}
		byPred[r.Pred] = append(byPred[r.Pred], r)
	}
	initial := &Authority{
		Owner:  a.Boot.TrustAnchor,
		Pins:   map[uint64]string{a.Boot.RecoveryEpoch: a.Boot.Recipient},
		Grants: map[wire.ID]*Grant{},
	}
	bootDigest := a.Bootstrap.Digest
	type item struct {
		pred   wire.Digest
		number uint64
		auth   *Authority
		parent *Revision
	}
	queue := []item{{bootDigest, 0, initial, nil}}
	for len(queue) > 0 {
		it := queue[0]
		queue = queue[1:]
		kids := byPred[it.pred]
		sort.Slice(kids, func(i, j int) bool { return bytes.Compare(kids[i].Digest[:], kids[j].Digest[:]) < 0 })
		for _, r := range kids {
			if r.Number != it.number+1 {
				r.Invalid = fmt.Sprintf("names number %d on predecessor number %d", r.Number, it.number)
				continue
			}
			if err := a.verifyRevision(r, it.auth); err != nil {
				var u *wire.UnsupportedError
				if errors.As(err, &u) {
					a.Report.Add(Unsupported, "revision %d (%s): %v", r.Number, r.short(), err)
				}
				r.Invalid = err.Error()
				continue
			}
			r.Verified = true
			r.Parent = it.parent
			if it.parent != nil {
				it.parent.Children = append(it.parent.Children, r)
			}
			h.Verified = append(h.Verified, r)
			queue = append(queue, item{r.Digest, r.Number, r.Auth, r})
		}
	}
	for _, r := range h.Verified {
		if len(r.Children) == 0 {
			h.Heads = append(h.Heads, r)
		}
		if r.Number > h.MaxNumber {
			h.MaxNumber = r.Number
		}
	}
	if len(h.Verified) == 0 {
		a.Report.Add(MissingRevision, "no revision verifies on the bootstrap; revision 1 is missing or invalid")
	}
	for _, r := range h.Verified {
		if !r.HasCont {
			continue
		}
		for _, hd := range h.Heads {
			if hd.Digest == r.ContDigest && hd.Number == r.ContNumber {
				h.Abandoned[hd.Digest] = r
			}
		}
	}
	for _, hd := range h.Heads {
		if h.Abandoned[hd.Digest] == nil {
			h.Remaining = append(h.Remaining, hd)
		}
	}
	// The kit is judged before a fork is: a foreign kit reads nothing,
	// whatever the state of the history.
	if err := a.checkKit(h, initial, branch); err != nil {
		a.Report.AddErr(err)
		h.WrongKit = true
		return h
	}
	// Gaps: any record that names a revision number above the highest
	// verified branch head.
	for _, r := range h.All {
		if r.ParseErr == nil && !r.Verified && r.Number > h.MaxNumber {
			why := r.Invalid
			if why == "" {
				why = "its predecessor is not a verified revision"
			}
			h.Gaps = append(h.Gaps, fmt.Sprintf("revision record %s names revision %d above the highest verified head %d (%s)", r.short(), r.Number, h.MaxNumber, why))
		}
	}
	for _, r := range h.All {
		if r.ParseErr == nil && !r.Verified && r.Number <= h.MaxNumber {
			why := r.Invalid
			if why == "" {
				why = "its predecessor is not a verified revision"
			}
			a.Notes = append(a.Notes, fmt.Sprintf("revision record %s (number %d) does not verify: %s", r.short(), r.Number, why))
		}
	}
	for _, g := range h.Gaps {
		a.Report.Add(MissingRevision, "%s", g)
	}
	// Select the history.
	switch {
	case len(h.Remaining) == 1 && branch == "":
		h.Selected = h.Remaining[0]
	case len(h.Remaining) > 0 && branch != "":
		match := matchBranch(h.Remaining, branch)
		if len(match) == 1 {
			h.Selected = match[0]
		} else if len(match) == 0 {
			a.Report.Add(Usage, "--branch %s names no remaining branch head", branch)
		} else {
			a.Report.Add(Usage, "--branch %s names %d branch heads; give more digits", branch, len(match))
		}
	case len(h.Remaining) > 1:
		a.Report.Add(Conflicting, "fork: %d branch heads remain (%s); name one with --branch", len(h.Remaining), describeHeads(h.Remaining))
	case len(h.Verified) > 0:
		a.Report.Add(Conflicting, "every branch head is abandoned by a continuation")
	}
	if h.Selected != nil {
		for r := h.Selected; r != nil; r = r.Parent {
			h.Chain = append(h.Chain, r)
		}
		for i, j := 0, len(h.Chain)-1; i < j; i, j = i+1, j-1 {
			h.Chain[i], h.Chain[j] = h.Chain[j], h.Chain[i]
		}
	}
	return h
}

// branchMatches matches a head by a hex prefix of its digest or its id, or
// a revision of its chain by digest prefix.
func branchMatches(hd *Revision, sel string) bool {
	sel = strings.ToLower(sel)
	for r := hd; r != nil; r = r.Parent {
		if strings.HasPrefix(hex.EncodeToString(r.Digest[:]), sel) || strings.HasPrefix(hex.EncodeToString(r.ID[:]), sel) {
			return true
		}
	}
	return false
}

// checkKit compares the recipient of the kit with the one that the history
// pins for the recovery epoch of the kit.
//
// One head, or the one that --branch names, decides alone. At an unresolved
// fork the state that the branches share decides. That state always holds the
// pin of the bootstrap for the bootstrap epoch, so a kit whose epoch it does
// not pin does not match the bootstrap either. When no revision verifies, only
// the pin of the bootstrap is left.
func (a *Archive) checkKit(h *History, initial *Authority, branch string) error {
	heads := h.Remaining
	if len(heads) == 0 {
		heads = h.Heads
	}
	if branch != "" {
		if named := matchBranch(heads, branch); len(named) == 1 {
			heads = named
		}
	}
	au := initial
	if r := commonRevision(heads); r != nil {
		au = r.Auth
	}
	epoch := a.Kit.RecoveryEpoch
	pin, ok := au.Pins[epoch]
	switch {
	case ok && pin == a.Kit.Identity.Recipient().String():
		return nil
	case ok:
		return Fail(WrongKey, "the kit does not open recovery epoch %d: the history pins another recipient", epoch)
	case len(heads) > 1:
		return Fail(WrongKey, "the kit opens recovery epoch %d, which the %d branches of a fork do not share (%s); name one with --branch", epoch, len(heads), describeHeads(heads))
	}
	return Fail(WrongKey, "the kit opens recovery epoch %d, which the verified history never pins", epoch)
}

// commonRevision is the last revision that the chains of all heads hold, or
// nil when they share only the bootstrap.
func commonRevision(heads []*Revision) *Revision {
	if len(heads) == 0 {
		return nil
	}
	count := map[*Revision]int{}
	for _, hd := range heads {
		for r := hd; r != nil; r = r.Parent {
			count[r]++
		}
	}
	for r := heads[0]; r != nil; r = r.Parent {
		if count[r] == len(heads) {
			return r
		}
	}
	return nil
}

func describeHeads(heads []*Revision) string {
	var out []string
	for _, hd := range heads {
		out = append(out, fmt.Sprintf("revision %d digest %s", hd.Number, hex.EncodeToString(hd.Digest[:])))
	}
	return strings.Join(out, "; ")
}

// matchBranch returns the heads that a --branch selector names.
func matchBranch(heads []*Revision, sel string) []*Revision {
	var out []*Revision
	for _, hd := range heads {
		if branchMatches(hd, sel) {
			out = append(out, hd)
		}
	}
	return out
}

// verifyRevision checks a candidate on a verified predecessor whose
// authority is parent, and sets r.Auth and r.Ops.
func (a *Archive) verifyRevision(r *Revision, parent *Authority) error {
	n := r.Number
	if r.VaultID != a.Boot.VaultID {
		return errors.New("names another vault")
	}
	if n == 1 {
		if r.ID != a.Boot.FirstRevision {
			return errors.New("revision 1 does not have the revision id that the bootstrap names")
		}
	} else if r.Scope != parent.VaultScope {
		return errors.New("does not have the vault scope")
	}
	switch {
	case n == 1 && r.AccessEpoch == 0:
		return errors.New("names access epoch 0")
	case n > 1 && (r.AccessEpoch < parent.Epoch || r.AccessEpoch-parent.Epoch > 1):
		return fmt.Errorf("names access epoch %d after epoch %d; it may stay or rise by one", r.AccessEpoch, parent.Epoch)
	}
	rec := r.St.Rec
	if len(rec.Sigs) != 1 {
		return fmt.Errorf("has %d signatures, want 1", len(rec.Sigs))
	}
	if !rec.VerifySig(0) {
		return errors.New("its signature does not verify")
	}
	au := parent.clone()
	au.Epoch = r.AccessEpoch
	if n == 1 {
		au.VaultScope = r.Scope
	}
	for i, eb := range r.authority {
		if err := a.applyAuthority(au, eb, n); err != nil {
			return fmt.Errorf("authority entry %d: %w", i, err)
		}
	}
	if _, ok := au.Pins[r.RecoveryEpoch]; !ok {
		return fmt.Errorf("names recovery epoch %d, which is not pinned", r.RecoveryEpoch)
	}
	caps := au.SignerCaps(r.Signer, rec.Sigs[0].Key, n, r.CreatedAt)
	if caps == 0 {
		return fmt.Errorf("signer device %x holds no valid grant for the vault scope", r.Signer)
	}
	if len(r.authority) > 0 && caps&CapManage == 0 {
		return errors.New("has authority entries but its signer lacks manage")
	}
	if r.HasCont && caps&CapManage == 0 {
		return errors.New("carries a continuation but its signer is not an owner device")
	}
	r.Auth = au
	// Learn catalog keys from this revision's envelopes.
	a.learnCatalogKeys(r)
	ops, roots, err := a.decryptRevisionBody(r)
	if err != nil {
		var u *wire.UnsupportedError
		if errors.As(err, &u) {
			return err
		}
		if errors.Is(err, errNoKey) {
			r.BodyErr = err
			return nil
		}
		return err
	}
	inHeader := map[wire.Digest]bool{}
	for _, m := range r.Manifests {
		inHeader[m] = true
	}
	for i, op := range ops {
		need := uint64(CapContribute)
		switch op.Kind {
		case 1, 10, 11:
			need = CapManage
		case 2, 3, 4, 5, 6, 7, 8, 9:
		default:
			return &wire.UnsupportedError{What: fmt.Sprintf("operation kind %d", op.Kind)}
		}
		if caps&need == 0 {
			return fmt.Errorf("operation %d (kind %d) needs a capability its signer lacks", i, op.Kind)
		}
		if op.HasMan && !inHeader[op.Manifest] {
			return fmt.Errorf("operation %d names a manifest digest that header field 11 lacks", i)
		}
	}
	// A storage root needs manage, as an operation needs its capability:
	// without it the revision is invalid as a whole.
	if len(roots) > 0 && caps&CapManage == 0 {
		return errors.New("adds a storage root but its signer lacks manage")
	}
	r.Ops = ops
	r.Roots = roots
	return nil
}

var errNoKey = errors.New("no key of this kit opens the catalog key")

func (a *Archive) applyAuthority(au *Authority, eb *wire.Body, n uint64) error {
	if err := eb.CheckKnown("authority entry", 1, 2, 3, 4); err != nil {
		return err
	}
	kind, err := eb.U64(1)
	if err != nil {
		return err
	}
	content, err := eb.Bytes(2)
	if err != nil {
		return err
	}
	key, err := eb.Digest(3)
	if err != nil {
		return err
	}
	sig, err := eb.Sig(4)
	if err != nil {
		return err
	}
	name, ok := authorityKinds[kind]
	if !ok {
		return &wire.UnsupportedError{What: fmt.Sprintf("authority kind %d", kind)}
	}
	if key != au.Owner {
		return fmt.Errorf("%s is signed by a key other than the owner key", name)
	}
	if !wire.VerifyContext(key[:], "drive-archive:authority:"+name, content, sig) {
		return fmt.Errorf("%s signature does not verify", name)
	}
	c, err := eb.SubBody(content)
	if err != nil {
		return err
	}
	vid, err := c.ID(1)
	if err != nil {
		return err
	}
	if vid != a.Boot.VaultID {
		return fmt.Errorf("%s names another vault", name)
	}
	switch kind {
	case 1:
		if err := c.CheckKnown("grant", 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11); err != nil {
			return err
		}
		g := &Grant{RecordedAt: n}
		var errs []error
		var e error
		g.ID, e = c.ID(2)
		errs = append(errs, e)
		g.Device, e = c.ID(3)
		errs = append(errs, e)
		g.Key, e = c.Digest(4)
		errs = append(errs, e)
		g.Recipient, e = c.Text(5)
		errs = append(errs, e)
		g.Scope, e = c.ID(6)
		errs = append(errs, e)
		g.Caps, e = c.U64(7)
		errs = append(errs, e)
		g.AccessEpoch, e = c.U64(8)
		errs = append(errs, e)
		g.ExpiryRev, e = c.U64(9)
		errs = append(errs, e)
		g.ExpiryTime, e = c.U64(10)
		errs = append(errs, e)
		_, e = c.Bytes(11)
		errs = append(errs, e)
		if err := errors.Join(errs...); err != nil {
			return err
		}
		if g.Caps&^capAll != 0 {
			return fmt.Errorf("grant has invalid capability bits %#x", g.Caps)
		}
		if _, dup := au.Grants[g.ID]; dup {
			return errors.New("grant reuses a grant id")
		}
		au.Grants[g.ID] = g
		au.GrantOrder = append(au.GrantOrder, g.ID)
	case 2:
		if err := c.CheckKnown("revocation", 1, 2); err != nil {
			return err
		}
		id, err := c.ID(2)
		if err != nil {
			return err
		}
		g := au.Grants[id]
		if g == nil {
			return errors.New("revocation names an unknown grant")
		}
		if g.RevokedAt == 0 {
			g.RevokedAt = n
		}
	case 3:
		if err := c.CheckKnown("recovery pin", 1, 2, 3); err != nil {
			return err
		}
		ep, err := c.U64(2)
		if err != nil {
			return err
		}
		rc, err := c.Text(3)
		if err != nil {
			return err
		}
		if old, ok := au.Pins[ep]; ok && old != rc {
			return fmt.Errorf("recovery epoch %d is already pinned to another recipient", ep)
		}
		au.Pins[ep] = rc
	case 4:
		if err := c.CheckKnown("successor owner key", 1, 2); err != nil {
			return err
		}
		k, err := c.Digest(2)
		if err != nil {
			return err
		}
		au.Owner = k
	case 5:
		if err := c.CheckKnown("witness key", 1, 2); err != nil {
			return err
		}
		k, err := c.Digest(2)
		if err != nil {
			return err
		}
		if !au.isWitness(k) {
			au.Witnesses = append(au.Witnesses, k)
		}
	case 6:
		if err := c.CheckKnown("witness policy", 1, 2, 3); err != nil {
			return err
		}
		m, err := c.U64(2)
		if err != nil {
			return err
		}
		t, err := c.U64(3)
		if err != nil {
			return err
		}
		wn := uint64(len(au.Witnesses))
		if wn+m+1 < wn || t < (wn+m+2)/2 || t > wn {
			return fmt.Errorf("witness policy t=%d m=%d with %d witness keys breaks t >= ceil((n+m+1)/2) and t <= n", t, m, wn)
		}
		au.PolicyM, au.PolicyT, au.HasPolicy = m, t, true
	}
	return nil
}

// openEnvelope opens an envelope body (section 6.2) with the kit identity
// and returns the wrapped identity.
func (a *Archive) openEnvelope(env *wire.Body) (age.Identity, error) {
	if err := env.CheckKnown("envelope", 1, 2, 3); err != nil {
		return nil, err
	}
	ct, err := env.Bytes(3)
	if err != nil {
		return nil, err
	}
	pt, err := ageDecrypt(ct, a.identities...)
	if err != nil {
		return nil, errNoKey
	}
	id, err := age.ParseX25519Identity(strings.TrimSpace(string(pt)))
	if err != nil {
		return nil, fmt.Errorf("an envelope holds no age identity: %w", err)
	}
	return id, nil
}

func (a *Archive) learnCatalogKeys(r *Revision) {
	for _, ce := range r.catEnvelopes {
		if ce.CheckKnown("catalog key envelope", 1, 2, 3) != nil {
			continue
		}
		scope, e1 := ce.ID(1)
		ep, e2 := ce.U64(2)
		env, e3 := ce.Nested(3)
		if errors.Join(e1, e2, e3) != nil {
			continue
		}
		k := catKey{scope, ep}
		if a.catalogKeys[k] != nil {
			continue
		}
		if id, err := a.openEnvelope(env); err == nil {
			a.catalogKeys[k] = id
		}
	}
	k := catKey{r.Scope, r.AccessEpoch}
	if a.catalogKeys[k] == nil {
		for _, er := range a.envelopes[r.Digest] {
			env, err := er.Nested(3)
			if err != nil {
				continue
			}
			if id, err := a.openEnvelope(env); err == nil {
				a.catalogKeys[k] = id
				break
			}
		}
	}
}

func ageDecrypt(ct []byte, ids ...age.Identity) ([]byte, error) {
	rd, err := age.Decrypt(bytes.NewReader(ct), ids...)
	if err != nil {
		return nil, err
	}
	return io.ReadAll(rd)
}

func (a *Archive) decryptRevisionBody(r *Revision) ([]*Op, []StorageRoot, error) {
	key := a.catalogKeys[catKey{r.Scope, r.AccessEpoch}]
	if key == nil {
		return nil, nil, errNoKey
	}
	pt, err := ageDecrypt(r.encBody, key)
	if err != nil {
		return nil, nil, fmt.Errorf("its encrypted body does not decrypt: %v", err)
	}
	body, err := wire.ParseBody(pt)
	if err != nil {
		return nil, nil, fmt.Errorf("its body is malformed: %v", err)
	}
	if err := body.CheckKnown("revision body", 1, 2); err != nil {
		return nil, nil, err
	}
	obs, err := body.BodyList(1)
	if err != nil {
		return nil, nil, fmt.Errorf("its operations are malformed: %v", err)
	}
	var ops []*Op
	for i, ob := range obs {
		if err := ob.CheckKnown("operation", 1, 2, 3, 4, 5, 6, 7, 8, 9); err != nil {
			return nil, nil, err
		}
		op := &Op{}
		var errs []error
		var e error
		op.Kind, e = ob.U64(1)
		errs = append(errs, e)
		op.Node, e = ob.ID(2)
		errs = append(errs, e)
		if ob.Has(3) {
			op.Parent, e = ob.ID(3)
			op.HasParent = true
			errs = append(errs, e)
		}
		if ob.Has(4) {
			op.Name, _ = ob.Bytes(4)
			op.HasName = true
		}
		if ob.Has(5) {
			op.Version, e = ob.ID(5)
			op.HasVer = true
			errs = append(errs, e)
		}
		if ob.Has(6) {
			op.Manifest, e = ob.Digest(6)
			op.HasMan = true
			errs = append(errs, e)
		}
		if ob.Has(7) {
			op.MTime, e = ob.I64(7)
			op.HasMTime = true
			errs = append(errs, e)
		}
		op.Flags, e = ob.U64(8)
		errs = append(errs, e)
		if ob.Has(9) {
			op.Placement, _ = ob.Bytes(9)
			op.HasPlace = true
		}
		if err := errors.Join(errs...); err != nil {
			return nil, nil, fmt.Errorf("operation %d is malformed: %v", i, err)
		}
		ops = append(ops, op)
	}
	var roots []StorageRoot
	if body.Has(2) {
		rbs, err := body.BodyList(2)
		if err != nil {
			return nil, nil, fmt.Errorf("its storage roots are malformed: %v", err)
		}
		for _, rb := range rbs {
			if err := rb.CheckKnown("storage root", 1, 2, 3); err != nil {
				return nil, nil, err
			}
			var sr StorageRoot
			var e1, e2, e3 error
			sr.Target, e1 = rb.ID(1)
			sr.Kind, e2 = rb.Text(2)
			sr.Hint, e3 = rb.Text(3)
			if err := errors.Join(e1, e2, e3); err != nil {
				return nil, nil, fmt.Errorf("a storage root is malformed: %v", err)
			}
			roots = append(roots, sr)
		}
	}
	return ops, roots, nil
}
