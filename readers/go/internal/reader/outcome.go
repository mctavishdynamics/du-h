// Package reader is the independent Go recovery reader of the drive archive.
// It is written from docs/ARCHIVE-FORMAT.md and the reader specification
// only, and shares no code with any other reader.
package reader

import (
	"errors"
	"fmt"
	"sort"
	"strings"
	"unicode"
)

// Outcome is an exit code of section 14.
type Outcome int

// The outcomes, in precedence order.
const (
	Complete           Outcome = 0
	Usage              Outcome = 2
	WrongKey           Outcome = 10
	InsufficientAccess Outcome = 11
	Unsupported        Outcome = 12
	MissingObjects     Outcome = 20
	MissingRevision    Outcome = 21
	DamagedCiphertext  Outcome = 22
	Conflicting        Outcome = 23
	IncompleteRestore  Outcome = 30
	DestinationProblem Outcome = 31
)

var precedence = []Outcome{Usage, WrongKey, InsufficientAccess, Unsupported, MissingObjects,
	MissingRevision, DamagedCiphertext, Conflicting, IncompleteRestore, DestinationProblem}

// Name returns the outcome name of ReaderOutcomes.
func (o Outcome) Name() string {
	switch o {
	case Complete:
		return "complete"
	case Usage:
		return "usage"
	case WrongKey:
		return "wrong key"
	case InsufficientAccess:
		return "insufficient access"
	case Unsupported:
		return "unsupported format"
	case MissingObjects:
		return "missing objects"
	case MissingRevision:
		return "missing revision"
	case DamagedCiphertext:
		return "damaged ciphertext"
	case Conflicting:
		return "conflicting histories"
	case IncompleteRestore:
		return "incomplete restore"
	case DestinationProblem:
		return "destination problem"
	}
	return fmt.Sprintf("outcome %d", int(o))
}

// Shown is text for the terminal. A name of the vault may hold line breaks
// and control sequences; as escapes they cannot hide a line or write one.
func Shown(s string) string {
	var b strings.Builder
	for _, r := range s {
		if unicode.IsControl(r) || unicode.Is(unicode.Bidi_Control, r) || r == 0x2028 || r == 0x2029 {
			fmt.Fprintf(&b, `\u{%x}`, r)
		} else {
			b.WriteRune(r)
		}
	}
	return b.String()
}

// Failure is a fatal error with its outcome.
type Failure struct {
	Outcome Outcome
	Msg     string
}

func (f *Failure) Error() string { return f.Msg }

// Fail builds a Failure.
func Fail(o Outcome, format string, args ...any) error {
	return &Failure{Outcome: o, Msg: fmt.Sprintf(format, args...)}
}

// OutcomeOf extracts the outcome of an error.
func OutcomeOf(err error) Outcome {
	var f *Failure
	if errors.As(err, &f) {
		return f.Outcome
	}
	return Usage
}

// Report collects every outcome that applies, with its messages.
type Report struct {
	found map[Outcome][]string
}

// Add records an outcome.
func (r *Report) Add(o Outcome, format string, args ...any) {
	if r.found == nil {
		r.found = map[Outcome][]string{}
	}
	r.found[o] = append(r.found[o], fmt.Sprintf(format, args...))
}

// AddErr records the outcome of an error.
func (r *Report) AddErr(err error) { r.Add(OutcomeOf(err), "%s", err.Error()) }

// Has reports whether an outcome was recorded.
func (r *Report) Has(o Outcome) bool { return len(r.found[o]) > 0 }

// Exit is the first outcome in the list that applies.
func (r *Report) Exit() Outcome {
	for _, o := range precedence {
		if r.Has(o) {
			return o
		}
	}
	return Complete
}

// Lines lists every outcome that applies with its messages.
func (r *Report) Lines() []string {
	var keys []int
	for o := range r.found {
		keys = append(keys, int(o))
	}
	sort.Ints(keys)
	var out []string
	for _, k := range keys {
		for _, m := range r.found[Outcome(k)] {
			out = append(out, fmt.Sprintf("%s (%d): %s", Outcome(k).Name(), k, m))
		}
	}
	return out
}
