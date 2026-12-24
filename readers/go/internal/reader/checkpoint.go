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
	Vault   wire.ID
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
	c.Vault, e1 = body.ID(1)
	c.Number, e2 = body.U64(2)
	c.Digest, e3 = body.Digest(3)
	c.Time, e4 = body.U64(4)
	c.Device, e5 = body.ID(5)
	if err := errors.Join(e1, e2, e3, e4, e5); err != nil {
		return nil, err
	}
	return c, nil
}

// CheckFreshness judges the checkpoint that the owner gave with --checkpoint
// and states the freshness basis. A checkpoint record that a source holds is
// only counted: whoever controls the source chose to show it, so it supports
// no claim and causes no finding.
func (a *Archive) CheckFreshness(h *History, savedPath string) {
	if savedPath != "" {
		a.checkSaved(h, savedPath)
	}
}

func (a *Archive) checkSaved(h *History, savedPath string) {
	raw, err := os.ReadFile(savedPath)
	if err != nil {
		a.Report.Add(Usage, "cannot read the checkpoint file: %v", err)
		return
	}
	rec, err := wire.ParseRecord(raw)
	if err != nil {
		a.Report.AddErr(recordFail(err, "the checkpoint file"))
		return
	}
	where := "saved checkpoint " + savedPath
	cp, err := a.judgeCheckpoint(h, rec, where)
	if err != nil {
		var u *wire.UnsupportedError
		if errors.As(err, &u) {
			a.Report.Add(Unsupported, "%v", err)
		} else {
			a.Report.AddErr(err)
		}
		return
	}
	if cp == nil || h.Selected == nil {
		return
	}
	head, au := h.Selected, h.Selected.Auth
	if !au.HasPolicy || au.PolicyT == 0 || uint64(cp.Cosigns) < au.PolicyT {
		h.Checkpoint = append(h.Checkpoint, fmt.Sprintf("%s at revision %d has %d witness cosignatures, fewer than the threshold: freshness unverified", where, cp.Number, cp.Cosigns))
		return
	}
	s := fmt.Sprintf("verified current as of revision %d, cosigned by %d of %d at %s", cp.Number, cp.Cosigns, len(au.Witnesses), unixText(cp.Time))
	if cp.Number < head.Number {
		s += fmt.Sprintf("; revisions %d to %d after it: freshness unverified", cp.Number+1, head.Number)
	} else {
		h.Fresh = true
	}
	h.Checkpoint = append(h.Checkpoint, s)
}

// judgeCheckpoint verifies a checkpoint against the selected head, or at a
// fork against the heads that remain. It returns nil without an error when no
// revision verifies, so that nothing can judge the checkpoint.
func (a *Archive) judgeCheckpoint(h *History, rec *wire.Record, where string) (*Checkpoint, error) {
	cp, err := parseCheckpoint(rec)
	if err != nil {
		var u *wire.UnsupportedError
		if errors.As(err, &u) {
			return nil, fmt.Errorf("%s: %w", where, err)
		}
		return nil, Fail(DamagedCiphertext, "%s is damaged: %v", where, err)
	}
	if !rec.VerifySig(0) {
		return nil, Fail(DamagedCiphertext, "%s does not verify: its first signature is not valid", where)
	}
	if cp.Vault != a.Boot.VaultID {
		return nil, Fail(Conflicting, "%s names another vault %x", where, cp.Vault)
	}
	heads := h.Remaining
	if h.Selected != nil {
		heads = []*Revision{h.Selected}
	}
	if len(heads) == 0 {
		return nil, nil
	}
	// The signer and the witnesses are judged under the authority of the
	// verified head.
	var top uint64
	owner, held := false, false
	for _, hd := range heads {
		if hd.Number > top {
			top = hd.Number
		}
		if hd.Auth.SignerCaps(cp.Device, rec.Sigs[0].Key, hd.Number, cp.Time)&CapManage != 0 {
			owner = true
		}
		for r := hd; r != nil; r = r.Parent {
			if r.Number == cp.Number && r.Digest == cp.Digest {
				held = true
			}
		}
	}
	if !owner {
		return nil, Fail(DamagedCiphertext, "%s does not verify: it is not signed by an owner device of this history", where)
	}
	if cp.Number > top {
		return nil, Fail(MissingRevision, "%s names revision %d (time %s) above the verified head %d: the sources lag or replay an old head", where, cp.Number, unixText(cp.Time), top)
	}
	if !held {
		return nil, Fail(Conflicting, "%s names revision %d with a digest that the history does not have", where, cp.Number)
	}
	if h.Selected != nil {
		seen := map[wire.Digest]bool{}
		for i := 1; i < len(rec.Sigs); i++ {
			k := rec.Sigs[i].Key
			if h.Selected.Auth.isWitness(k) && !seen[k] && rec.VerifySig(i) {
				seen[k] = true
				cp.Cosigns++
			}
		}
	}
	return cp, nil
}

func unixText(s uint64) string {
	return time.Unix(int64(s), 0).UTC().Format(time.RFC3339)
}
