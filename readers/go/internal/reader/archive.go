package reader

import (
	"bytes"
	"encoding/hex"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"time"

	"filippo.io/age"

	"du-h/readers/go/internal/wire"
)

// Storage prefixes of section 2.
const (
	bootstrapArea = "archive/bootstrap"
	recordsArea   = "archive/records"
	objectsArea   = "archive/objects"
)

// Source is one storage root given with --source.
type Source struct {
	Index        int
	Path         string
	HasBootstrap bool
	Revisions    map[wire.Digest]bool // revision digests this root holds
	Listed       int                  // records listed
}

// Stored is one distinct record of the records area, by digest.
type Stored struct {
	Rec     *wire.Record
	Keys    []string // "<source index>:<key>"
	Sources []int
}

// Archive is everything the reader loaded from the sources.
type Archive struct {
	Kit       *Kit
	Sources   []*Source
	Bootstrap *wire.Record
	Boot      Bootstrap
	Records   map[wire.Digest]*Stored
	Order     []wire.Digest // records in a stable order
	Ignored   map[string]int
	Report    Report
	Notes     []string // warnings for the summary

	identities  []age.Identity
	catalogKeys map[catKey]age.Identity
	envelopes   map[wire.Digest][]*wire.Body // key envelope records by owner digest
	damaged     []damagedCopy
}

// damagedCopy is a stored record that does not parse or verify.
type damagedCopy struct {
	name, source string
	err          error
	optional     bool // of a kind that changes no restore
}

// optionalRecord reports whether an intact header names a snapshot, an
// inventory, a sidecar or a checkpoint.
func optionalRecord(raw []byte) bool {
	if len(raw) < 16 || string(raw[:8]) != "DRVREC\r\n" {
		return false
	}
	switch raw[10] {
	case wire.TypeSnapshot, wire.TypeInventory, wire.TypeSidecar, wire.TypeCheckpoint:
		return true
	}
	return false
}

// checkRecord verifies what a record that recovery needs shows by itself:
// its fields and its one signature.
func checkRecord(rec *wire.Record) error {
	var known []uint16
	switch rec.Type {
	case wire.TypeRevision:
		known = []uint16{1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16}
	case wire.TypeManifest:
		known = []uint16{1, 2, 3, 4, 5, 6, 7, 8, 9, 10}
	case wire.TypeEnvelope:
		known = []uint16{1, 2, 3, 4}
	case wire.TypeBootstrap, wire.TypeSegment:
		return fmt.Errorf("a %s record does not belong in the records area", wire.TypeName(rec.Type))
	default:
		return nil
	}
	body, err := wire.ParseBody(rec.Body)
	if err != nil {
		return err
	}
	// The signature comes before the fields: damage can look like a field of
	// a newer writer. One that is truly unknown is reported where it is used.
	if !signed(rec) || len(rec.Sigs) != 1 && body.CheckKnown(wire.TypeName(rec.Type), known...) == nil {
		return errors.New("its signature does not verify")
	}
	return nil
}

// signed says whether the first signature verifies. A record without one is
// damaged and never merely unsupported.
func signed(rec *wire.Record) bool {
	return len(rec.Sigs) > 0 && rec.VerifySig(0)
}

// reportDamaged reports each damaged record, unless another source holds a
// good record under the same key (section 7, rule 7).
func (a *Archive) reportDamaged() {
	good := map[string]bool{}
	for _, d := range a.Order {
		st := a.Records[d]
		err := checkRecord(st.Rec)
		for _, k := range st.Keys {
			src, name, _ := strings.Cut(k, ":")
			if err == nil {
				good[name] = true
				continue
			}
			i, _ := strconv.Atoi(src)
			a.damaged = append(a.damaged, damagedCopy{name, a.Sources[i].Path, err, false})
		}
	}
	for _, d := range a.damaged {
		switch {
		case d.optional:
			a.Notes = append(a.Notes, fmt.Sprintf("record %s in %s is damaged and ignored: %v", d.name, d.source, d.err))
		case good[d.name]:
			a.Notes = append(a.Notes, fmt.Sprintf("record %s in %s is damaged; another source holds a good copy: %v", d.name, d.source, d.err))
		default:
			a.Report.Add(DamagedCiphertext, "record %s is damaged in %s and no source holds a good copy: %v", d.name, d.source, d.err)
		}
	}
}

type catKey struct {
	scope wire.ID
	epoch uint64
}

// Bootstrap holds the fields of the bootstrap record (section 5).
type Bootstrap struct {
	VaultID       wire.ID
	TrustAnchor   wire.Digest
	Recipient     string
	RecoveryEpoch uint64
	FormatVersion uint64
	FirstRevision wire.ID
	NameKey       string
	CreatedAt     uint64
}

// NameKeyVersion1 is the only name key version this reader knows.
const NameKeyVersion1 = "nfc-simple-fold/icu4x-2/unicode-16.0.0"

// Open loads the kit's vault from the sources. A returned error is fatal;
// other findings go to the report.
func Open(kit *Kit, sources []string) (*Archive, error) {
	a := &Archive{
		Kit:         kit,
		Records:     map[wire.Digest]*Stored{},
		Ignored:     map[string]int{},
		identities:  []age.Identity{kit.Identity},
		catalogKeys: map[catKey]age.Identity{},
		envelopes:   map[wire.Digest][]*wire.Body{},
	}
	vault := hex.EncodeToString(kit.VaultID[:])
	var otherVaults []string
	var readable []*Source
	var refused []error // bootstrap copies that do not verify
	bootFrom := ""
	for i, p := range sources {
		s := &Source{Index: i, Path: p, Revisions: map[wire.Digest]bool{}}
		a.Sources = append(a.Sources, s)
		if strings.HasPrefix(p, "s3://") {
			a.Report.Add(InsufficientAccess, "this reader reads folders, not buckets: copy %s to a disk first, as RESTORE.md shows, or use drive-recover", p)
			continue
		}
		st, err := os.Stat(p)
		if err != nil || !st.IsDir() {
			a.Report.Add(InsufficientAccess, "source %s cannot be listed: %v", p, errOrNotDir(err))
			continue
		}
		if _, err := os.ReadDir(p); err != nil {
			a.Report.Add(InsufficientAccess, "source %s cannot be listed: %v", p, err)
			continue
		}
		readable = append(readable, s)
		raw, err := os.ReadFile(filepath.Join(p, bootstrapArea, vault))
		switch {
		case err == nil:
			rec, boot, err := a.checkBootstrap(raw)
			if err != nil {
				// Another source may hold a good copy.
				refused = append(refused, Fail(OutcomeOf(err), "%s: %v", p, err))
				continue
			}
			s.HasBootstrap = true
			if a.Bootstrap == nil {
				a.Bootstrap, a.Boot = rec, *boot
				bootFrom = p
			} else if !bytes.Equal(raw, a.Bootstrap.Raw) {
				return nil, Fail(Conflicting, "the roots disagree: the bootstrap in %s differs from the bootstrap in %s", p, bootFrom)
			}
		case errors.Is(err, fs.ErrNotExist):
			ents, _ := os.ReadDir(filepath.Join(p, bootstrapArea))
			for _, e := range ents {
				if !strings.HasPrefix(e.Name(), ".") {
					otherVaults = append(otherVaults, e.Name())
				}
			}
		default:
			a.Report.Add(InsufficientAccess, "cannot read the bootstrap in %s: %v", p, err)
		}
	}
	if a.Bootstrap == nil && kit.Bootstrap != nil && holdsRecords(readable, vault) {
		// The kit holds a copy for a vault whose bootstrap object is lost.
		if rec, boot, err := a.checkBootstrap(kit.Bootstrap); err == nil {
			a.Bootstrap, a.Boot = rec, *boot
			for _, err := range refused {
				o := OutcomeOf(err)
				if o == WrongKey {
					o = DamagedCiphertext // an object that the kit refuses
				}
				a.Report.Add(o, "no source holds a good bootstrap object (%v); the copy in the kit is used and everything else goes on", err)
			}
			if len(refused) == 0 && !a.Report.Has(InsufficientAccess) {
				a.Report.Add(MissingObjects, "the bootstrap object is in no source; the copy in the kit is used and everything else goes on")
			}
			refused = nil
		}
	}
	if a.Bootstrap == nil {
		if len(refused) > 0 {
			sort.SliceStable(refused, func(i, j int) bool { return OutcomeOf(refused[i]) < OutcomeOf(refused[j]) })
			return nil, refused[0]
		}
		if a.Report.Has(InsufficientAccess) {
			return nil, Fail(InsufficientAccess, "%s", strings.Join(a.Report.found[InsufficientAccess], "; "))
		}
		if len(otherVaults) > 0 {
			return nil, Fail(WrongKey, "the kit does not open this vault: the kit is for vault %s, the sources hold vault %s", vault, strings.Join(otherVaults, ", "))
		}
		return nil, Fail(MissingObjects, "no source holds the bootstrap of vault %s at %s/", vault, bootstrapArea)
	}
	for _, err := range refused {
		a.Notes = append(a.Notes, fmt.Sprintf("damaged copy of the bootstrap, not used: %v", err))
	}
	for _, s := range readable {
		a.loadRecords(s, vault)
	}
	a.reportDamaged()
	for _, s := range a.Sources {
		if !s.HasBootstrap && s.Listed > 0 {
			a.Notes = append(a.Notes, fmt.Sprintf("root %s holds records of the vault but no bootstrap", s.Path))
		}
	}
	sort.Slice(a.Order, func(i, j int) bool { return bytes.Compare(a.Order[i][:], a.Order[j][:]) < 0 })
	a.indexEnvelopes()
	return a, nil
}

func errOrNotDir(err error) error {
	if err != nil {
		return err
	}
	return errors.New("not a directory")
}

// holdsRecords reports whether a source holds any record of the vault.
func holdsRecords(sources []*Source, vault string) bool {
	for _, s := range sources {
		if ents, err := os.ReadDir(filepath.Join(s.Path, recordsArea, vault)); err == nil && len(ents) > 0 {
			return true
		}
	}
	return false
}

// checkBootstrap verifies one bootstrap record against the kit.
func (a *Archive) checkBootstrap(raw []byte) (*wire.Record, *Bootstrap, error) {
	b := &Bootstrap{}
	rec, err := a.openBootstrap(raw, b)
	return rec, b, err
}

func (a *Archive) openBootstrap(raw []byte, b *Bootstrap) (*wire.Record, error) {
	rec, err := wire.ParseRecord(raw)
	if err != nil {
		return nil, recordFail(err, "the bootstrap")
	}
	if rec.Type != wire.TypeBootstrap {
		return nil, Fail(DamagedCiphertext, "the object at the bootstrap key is a %s record", wire.TypeName(rec.Type))
	}
	body, err := wire.ParseBody(rec.Body)
	if err != nil {
		return nil, Fail(DamagedCiphertext, "the bootstrap is damaged: %v", err)
	}
	// The record vouches for itself first: a damaged one says nothing about
	// the kit or the format.
	if !signed(rec) {
		return nil, Fail(DamagedCiphertext, "the bootstrap is damaged: its own signature does not verify")
	}
	if err := body.CheckKnown("the bootstrap", 1, 2, 3, 4, 5, 6, 7, 8); err != nil {
		return nil, Fail(Unsupported, "%v", err)
	}
	errs := []error{}
	var e error
	b.VaultID, e = body.ID(1)
	errs = append(errs, e)
	b.TrustAnchor, e = body.Digest(2)
	errs = append(errs, e)
	b.Recipient, e = body.Text(3)
	errs = append(errs, e)
	b.RecoveryEpoch, e = body.U64(4)
	errs = append(errs, e)
	b.FormatVersion, e = body.U64(5)
	errs = append(errs, e)
	b.FirstRevision, e = body.ID(6)
	errs = append(errs, e)
	b.NameKey, e = body.Text(7)
	errs = append(errs, e)
	b.CreatedAt, e = body.U64(8)
	errs = append(errs, e)
	if err := errors.Join(errs...); err != nil {
		return nil, Fail(DamagedCiphertext, "the bootstrap is damaged: %v", err)
	}
	if len(rec.Sigs) != 1 {
		return nil, Fail(DamagedCiphertext, "the bootstrap is damaged: it has %d signatures", len(rec.Sigs))
	}
	if b.VaultID != a.Kit.VaultID {
		return nil, Fail(WrongKey, "the kit does not open this vault: the bootstrap names vault %x", b.VaultID)
	}
	if b.TrustAnchor != a.Kit.TrustAnchor {
		return nil, Fail(WrongKey, "the kit does not open this vault: its trust anchor differs from the bootstrap's")
	}
	if rec.Sigs[0].Key != b.TrustAnchor {
		return nil, Fail(DamagedCiphertext, "the bootstrap signature by the trust anchor does not verify")
	}
	if b.FormatVersion != wire.FormatVersion {
		return nil, Fail(Unsupported, "the bootstrap names archive format version %d; this reader knows version 1", b.FormatVersion)
	}
	if b.NameKey != NameKeyVersion1 {
		return nil, Fail(Unsupported, "the bootstrap names name key version %q; this reader knows %q", b.NameKey, NameKeyVersion1)
	}
	return rec, nil
}

// recordFail maps a frame error to an outcome.
func recordFail(err error, what string) error {
	var u *wire.UnsupportedError
	if errors.As(err, &u) {
		return Fail(Unsupported, "%s: %v", what, err)
	}
	return Fail(DamagedCiphertext, "%s is damaged: %v", what, err)
}

func (a *Archive) loadRecords(s *Source, vault string) {
	dir := filepath.Join(s.Path, recordsArea, vault)
	ents, err := os.ReadDir(dir)
	if err != nil {
		if !errors.Is(err, fs.ErrNotExist) {
			a.Report.Add(InsufficientAccess, "cannot list %s: %v", dir, err)
		}
		return
	}
	fmt.Fprintf(os.Stderr, "loading %d records of %s\n", len(ents), Shown(s.Path))
	shown := time.Now()
	for _, e := range ents {
		name := e.Name()
		if strings.HasPrefix(name, ".") || !e.Type().IsRegular() {
			continue
		}
		if s.Listed++; time.Since(shown) > progressEvery {
			shown = time.Now()
			fmt.Fprintf(os.Stderr, "loaded %d of %d records of %s\n", s.Listed, len(ents), Shown(s.Path))
		}
		raw, err := os.ReadFile(filepath.Join(dir, name))
		if err != nil {
			a.Report.Add(InsufficientAccess, "cannot read record %s in %s: %v", name, s.Path, err)
			continue
		}
		rec, err := wire.ParseRecord(raw)
		if err != nil {
			var u *wire.UnsupportedError
			if errors.As(err, &u) {
				a.Report.Add(Unsupported, "record %s in %s: %v", name, s.Path, err)
			} else {
				a.damaged = append(a.damaged, damagedCopy{name, s.Path, err, optionalRecord(raw)})
			}
			continue
		}
		st := a.Records[rec.Digest]
		if st == nil {
			st = &Stored{Rec: rec}
			a.Records[rec.Digest] = st
			a.Order = append(a.Order, rec.Digest)
		}
		st.Keys = append(st.Keys, fmt.Sprintf("%d:%s", s.Index, name))
		if len(st.Sources) == 0 || st.Sources[len(st.Sources)-1] != s.Index {
			st.Sources = append(st.Sources, s.Index)
		}
		if rec.Type == wire.TypeRevision {
			s.Revisions[rec.Digest] = true
		}
		switch rec.Type {
		case wire.TypeInventory, wire.TypeSidecar:
			a.Ignored[wire.TypeName(rec.Type)]++
		}
	}
}

// RecordsOfType returns the distinct records of a type in stable order.
func (a *Archive) RecordsOfType(t uint8) []*Stored {
	var out []*Stored
	for _, d := range a.Order {
		if st := a.Records[d]; st.Rec.Type == t {
			out = append(out, st)
		}
	}
	return out
}

// indexEnvelopes collects key envelope records (section 10). Their signer
// is checked when an envelope is used.
func (a *Archive) indexEnvelopes() {
	for _, st := range a.RecordsOfType(wire.TypeEnvelope) {
		body, err := wire.ParseBody(st.Rec.Body)
		if err != nil {
			a.Notes = append(a.Notes, fmt.Sprintf("key envelope record %x is malformed: %v", st.Rec.Digest[:8], err))
			continue
		}
		if err := body.CheckKnown("key envelope record", 1, 2, 3, 4); err != nil {
			if signed(st.Rec) {
				a.Report.Add(Unsupported, "%v", err)
			}
			continue
		}
		vid, err1 := body.ID(1)
		owner, err2 := body.Digest(2)
		_, err3 := body.Nested(3)
		_, err4 := body.ID(4)
		if err := errors.Join(err1, err2, err3, err4); err != nil || vid != a.Boot.VaultID || len(st.Rec.Sigs) != 1 || !st.Rec.VerifySig(0) {
			a.Notes = append(a.Notes, fmt.Sprintf("key envelope record %x is invalid and ignored", st.Rec.Digest[:8]))
			continue
		}
		a.envelopes[owner] = append(a.envelopes[owner], body)
	}
}

// ReadObject reads an object of the vault from one source.
func (a *Archive) ReadObject(src int, id wire.ID) ([]byte, error) {
	p := filepath.Join(a.Sources[src].Path, objectsArea, hex.EncodeToString(a.Boot.VaultID[:]), hex.EncodeToString(id[:]))
	return os.ReadFile(p)
}
