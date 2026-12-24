package reader

import (
	"errors"
	"fmt"
	"os"
	"time"

	"du-h/readers/go/internal/wire"
)

// Checkpoint is a decoded head checkpoint (section 11).
type Checkpoint struct {
	Where   string
	Number  uint64
	Digest  wire.Digest
	Time    uint64
	Device  wire.ID
	Cosigns int
}

func parseCheckpoint(rec *wire.Record) (*Checkpoint, error) {
	if rec.Type != wire.TypeCheckpoint {
		return nil, fmt.Errorf("is a %s record, not a checkpoint", wire.TypeName(rec.Type))
	}
	body, err := wire.ParseBody(rec.Body)
	if err != nil {
		return nil, err
	}
	if err := body.CheckKnown("head checkpoint", 1, 2, 3, 4, 5); err != nil {
		return nil, err
	}
	c := &Checkpoint{}
	var e1, e2, e3, e4, e5 error
	var vid wire.ID
	vid, e1 = body.ID(1)
	c.Number, e2 = body.U64(2)
	c.Digest, e3 = body.Digest(3)
	c.Time, e4 = body.U64(4)
	c.Device, e5 = body.ID(5)
	if err := errors.Join(e1, e2, e3, e4, e5); err != nil {
		return nil, err
	}
	_ = vid
	return c, nil
}

// CheckFreshness evaluates every checkpoint, the saved one given with
// --checkpoint and those in the records area, against the selected head,
// and states the freshness basis.
func (a *Archive) CheckFreshness(h *History, savedPath string) {
	type cand struct {
		rec   *wire.Record
		where string
		given bool // by the owner, who asked for this check
	}
	// refuse notes a checkpoint of the archive that proves nothing. The one
	// that the owner gave is an outcome: the check did not happen.
	refuse := func(c cand, o Outcome, format string, args ...any) {
		text := c.where + " " + fmt.Sprintf(format, args...)
		if c.given {
			a.Report.Add(o, "%s", text)
		} else {
			a.Notes = append(a.Notes, text+" and is ignored")
		}
	}
	var cands []cand
	if savedPath != "" {
		raw, err := os.ReadFile(savedPath)
		if err != nil {
			a.Report.Add(Usage, "cannot read the checkpoint file: %v", err)
		} else if rec, err := wire.ParseRecord(raw); err != nil {
			a.Report.AddErr(recordFail(err, "the checkpoint file"))
		} else {
			cands = append(cands, cand{rec, "saved checkpoint " + savedPath, true})
		}
	}
	for _, st := range a.RecordsOfType(wire.TypeCheckpoint) {
		cands = append(cands, cand{st.Rec, fmt.Sprintf("checkpoint record %x", st.Rec.Digest[:8]), false})
	}
	var head *Revision
	if h.Selected != nil {
		head = h.Selected
	}
	best := ""
	for _, c := range cands {
		cp, err := parseCheckpoint(c.rec)
		if err != nil {
			var u *wire.UnsupportedError
			if errors.As(err, &u) && signed(c.rec) {
				a.Report.Add(Unsupported, "%s: %v", c.where, err)
			} else {
				refuse(c, DamagedCiphertext, "is invalid (%v)", err)
			}
			continue
		}
		body, _ := wire.ParseBody(c.rec.Body)
		vid, _ := body.ID(1)
		if vid != a.Boot.VaultID {
			refuse(c, Conflicting, "names another vault")
			continue
		}
		if head == nil {
			// Without a selected history the checkpoint can still show a gap.
			if cp.Number > h.MaxNumber {
				h.MaxNamed = max(h.MaxNamed, cp.Number)
				a.Report.Add(MissingRevision, "%s names revision %d above the highest verified head %d: the sources lag or replay an old head", c.where, cp.Number, h.MaxNumber)
			}
			continue
		}
		au := head.Auth
		// The signer counts by its rights at the revision that the checkpoint
		// names; a later revocation takes nothing from an honest statement.
		then := au
		for _, r := range h.Chain {
			if r.Number <= cp.Number {
				then = r.Auth
			}
		}
		if h.Start != nil && cp.Number <= h.Start.Number {
			then = h.Start.Auth
		}
		if len(c.rec.Sigs) == 0 || then.SignerCaps(cp.Device, c.rec.Sigs[0].Key, cp.Number, cp.Time)&CapManage == 0 || !c.rec.VerifySig(0) {
			refuse(c, DamagedCiphertext, "is not signed by an owner device of this history")
			continue
		}
		seen := map[wire.Digest]bool{}
		for i := 1; i < len(c.rec.Sigs); i++ {
			k := c.rec.Sigs[i].Key
			if au.isWitness(k) && !seen[k] && c.rec.VerifySig(i) {
				seen[k] = true
				cp.Cosigns++
			}
		}
		if cp.Number > head.Number {
			h.MaxNamed = max(h.MaxNamed, cp.Number)
			a.Report.Add(MissingRevision, "%s names revision %d (time %s) above the verified head %d: the sources lag or replay an old head", c.where, cp.Number, unixText(cp.Time), head.Number)
			continue
		}
		if h.Start != nil && cp.Number < h.Start.Number {
			continue // before the snapshot, nothing is there to compare
		}
		var at *Revision
		for _, r := range h.Chain {
			if r.Number == cp.Number {
				at = r
			}
		}
		if at == nil || at.Digest != cp.Digest {
			a.Report.Add(Conflicting, "%s names revision %d with a digest that the selected history does not have", c.where, cp.Number)
			continue
		}
		n := len(au.Witnesses)
		if au.HasPolicy && au.PolicyT > 0 && uint64(cp.Cosigns) >= au.PolicyT {
			s := fmt.Sprintf("verified current as of revision %d, cosigned by %d of %d at %s", cp.Number, cp.Cosigns, n, unixText(cp.Time))
			if cp.Number < head.Number {
				s += fmt.Sprintf("; revisions %d to %d after it: freshness unverified", cp.Number+1, head.Number)
			} else {
				h.Fresh = true
			}
			best = s
		} else if best == "" {
			best = fmt.Sprintf("%s at revision %d has %d witness cosignatures, fewer than the threshold: freshness unverified", c.where, cp.Number, cp.Cosigns)
		}
	}
	if best != "" {
		h.Checkpoint = append(h.Checkpoint, best)
	}
}

func unixText(s uint64) string {
	return time.Unix(int64(s), 0).UTC().Format(time.RFC3339)
}
