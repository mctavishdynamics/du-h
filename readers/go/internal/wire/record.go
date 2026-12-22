package wire

import (
	"bytes"
	"crypto/ed25519"
	"encoding/binary"
	"fmt"

	"filippo.io/edwards25519"
	"lukechampine.com/blake3"
)

// Record types of section 3.
const (
	TypeBootstrap  = 1
	TypeSegment    = 2
	TypeManifest   = 3
	TypeRevision   = 4
	TypeSnapshot   = 5
	TypeInventory  = 6
	TypeEnvelope   = 7
	TypeSidecar    = 8
	TypeCheckpoint = 9
)

// FormatVersion is the only archive format version this reader knows.
const FormatVersion = 1

// Size bounds of sections 3 and 9.
const (
	MaxBody        = 64 << 20
	MaxSegmentText = 32 << 20
	MaxSegmentBody = MaxSegmentText + (512+1)*16 + 65536
	MaxSignatures  = 32
)

var magic = []byte{0x44, 0x52, 0x56, 0x52, 0x45, 0x43, 0x0d, 0x0a}

// TypeName returns the name used in the signature context.
func TypeName(t uint8) string {
	switch t {
	case TypeBootstrap:
		return "bootstrap"
	case TypeSegment:
		return "segment"
	case TypeManifest:
		return "manifest"
	case TypeRevision:
		return "revision"
	case TypeSnapshot:
		return "snapshot"
	case TypeInventory:
		return "inventory"
	case TypeEnvelope:
		return "envelope"
	case TypeSidecar:
		return "sidecar"
	case TypeCheckpoint:
		return "checkpoint"
	}
	return ""
}

// Signature is one detached signature of a record.
type Signature struct {
	Key Digest
	Sig []byte
}

// Record is a decoded record frame.
type Record struct {
	Raw     []byte
	Type    uint8
	Body    []byte
	Sigs    []Signature
	Digest  Digest
	headLen int
}

// ParseRecord checks the frame in the order the format requires: magic,
// format version, record type, then everything else.
func ParseRecord(raw []byte) (*Record, error) {
	if len(raw) < 8 || !bytes.Equal(raw[:8], magic) {
		return nil, Malformed("bad record magic")
	}
	if len(raw) < 10 {
		return nil, Malformed("truncated record header")
	}
	if v := binary.BigEndian.Uint16(raw[8:]); v != FormatVersion {
		return nil, &UnsupportedError{What: fmt.Sprintf("record of archive format version %d; this reader knows version %d", v, FormatVersion)}
	}
	if len(raw) < 11 {
		return nil, Malformed("truncated record header")
	}
	t := raw[10]
	if TypeName(t) == "" {
		return nil, &UnsupportedError{What: fmt.Sprintf("unknown record type %d in archive format version 1", t)}
	}
	if len(raw) < 16 {
		return nil, Malformed("truncated record header")
	}
	if raw[11] != 0 {
		return nil, &UnsupportedError{What: fmt.Sprintf("record flags %#x in archive format version 1", raw[11])}
	}
	l := binary.BigEndian.Uint32(raw[12:])
	limit := uint32(MaxBody)
	if t == TypeSegment {
		limit = MaxSegmentBody
	}
	if l > limit {
		return nil, Malformed("body of %d bytes exceeds %d", l, limit)
	}
	if uint64(len(raw)) < 17+uint64(l) {
		return nil, Malformed("record shorter than its body")
	}
	s := int(raw[16+l])
	if s > MaxSignatures {
		return nil, Malformed("%d signatures exceed %d", s, MaxSignatures)
	}
	if want := 17 + int(l) + 96*s; len(raw) != want {
		return nil, Malformed("record has %d bytes, its frame says %d", len(raw), want)
	}
	r := &Record{Raw: raw, Type: t, Body: raw[16 : 16+l], headLen: 16 + int(l), Digest: Hash(raw)}
	off := 17 + int(l)
	for i := 0; i < s; i++ {
		var sg Signature
		copy(sg.Key[:], raw[off:off+32])
		sg.Sig = raw[off+32 : off+96]
		r.Sigs = append(r.Sigs, sg)
		off += 96
	}
	return r, nil
}

// SignedMessage is the message every signature of the record covers.
func (r *Record) SignedMessage() []byte {
	msg := make([]byte, 0, 16+len(TypeName(r.Type))+r.headLen)
	msg = append(msg, "drive-archive:"...)
	msg = append(msg, TypeName(r.Type)...)
	msg = append(msg, 0)
	return append(msg, r.Raw[:r.headLen]...)
}

// VerifySig checks signature i of the record.
func (r *Record) VerifySig(i int) bool {
	if i >= len(r.Sigs) {
		return false
	}
	return VerifyStrict(r.Sigs[i].Key[:], r.SignedMessage(), r.Sigs[i].Sig)
}

// Hash is BLAKE3-256.
func Hash(b []byte) Digest { return Digest(blake3.Sum256(b)) }

// VerifyStrict verifies an Ed25519 signature (RFC 8032) with strict rules:
// the public key and R must be canonical encodings of points that are not of
// small order, S must be canonical (crypto/ed25519 checks S < L), and the
// cofactorless equation must hold (crypto/ed25519 compares the encoding of
// R). The format names "strict rules" without defining them; see the
// report of this reader.
func VerifyStrict(pub, msg, sig []byte) bool {
	if len(pub) != ed25519.PublicKeySize || len(sig) != ed25519.SignatureSize {
		return false
	}
	if !strictPoint(pub) || !strictPoint(sig[:32]) {
		return false
	}
	return ed25519.Verify(ed25519.PublicKey(pub), msg, sig)
}

func strictPoint(enc []byte) bool {
	p, err := new(edwards25519.Point).SetBytes(enc)
	if err != nil {
		return false
	}
	if !bytes.Equal(p.Bytes(), enc) {
		return false // non-canonical encoding
	}
	small := new(edwards25519.Point).MultByCofactor(p)
	return small.Equal(edwards25519.NewIdentityPoint()) != 1
}

// VerifyContext verifies a signature over context || NUL || content.
func VerifyContext(pub []byte, context string, content, sig []byte) bool {
	msg := make([]byte, 0, len(context)+1+len(content))
	msg = append(msg, context...)
	msg = append(msg, 0)
	msg = append(msg, content...)
	return VerifyStrict(pub, msg, sig)
}
