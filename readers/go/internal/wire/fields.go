// Package wire decodes the field encoding and the record frame of
// docs/ARCHIVE-FORMAT.md sections 3 and 4. It is written from the published
// format only.
package wire

import (
	"encoding/binary"
	"errors"
	"fmt"
	"unicode/utf8"
)

// Bounds of section 4.
const (
	MaxListItems = 1 << 20
	MaxDepth     = 8
)

// ErrMalformed marks bytes that break the encoding.
var ErrMalformed = errors.New("malformed")

// UnsupportedError marks a record that needs a newer reader.
type UnsupportedError struct {
	What string
}

func (e *UnsupportedError) Error() string { return "unsupported format: " + e.What }

// Malformed builds an error that wraps ErrMalformed.
func Malformed(format string, args ...any) error {
	return fmt.Errorf("%w: %s", ErrMalformed, fmt.Sprintf(format, args...))
}

// Field is one tag-length-value field.
type Field struct {
	Tag      uint16 // tag number, 1..32767
	Critical bool
	Value    []byte
}

// Body is a decoded sequence of fields with strictly ascending tag numbers.
type Body struct {
	Fields []Field
	depth  int
}

// ParseBody decodes a top-level body (depth 1).
func ParseBody(b []byte) (*Body, error) { return parseBody(b, 1) }

func parseBody(b []byte, depth int) (*Body, error) {
	if depth > MaxDepth {
		return nil, Malformed("bodies nest deeper than %d", MaxDepth)
	}
	body := &Body{depth: depth}
	var last uint16
	for off := 0; off < len(b); {
		if len(b)-off < 6 {
			return nil, Malformed("truncated field header")
		}
		raw := binary.BigEndian.Uint16(b[off:])
		n := binary.BigEndian.Uint32(b[off+2:])
		off += 6
		tag := raw & 0x7fff
		if tag == 0 {
			return nil, Malformed("tag number 0")
		}
		if tag <= last {
			return nil, Malformed("tag %d does not ascend after %d", tag, last)
		}
		if uint64(n) > uint64(len(b)-off) {
			return nil, Malformed("field %d length %d exceeds the %d bytes that remain", tag, n, len(b)-off)
		}
		body.Fields = append(body.Fields, Field{Tag: tag, Critical: raw&0x8000 != 0, Value: b[off : off+int(n)]})
		off += int(n)
		last = tag
	}
	return body, nil
}

// CheckKnown makes the body unsupported when a critical field has a tag
// number outside known. Unknown non-critical fields are ignored.
func (b *Body) CheckKnown(what string, known ...uint16) error {
	for _, f := range b.Fields {
		ok := false
		for _, k := range known {
			if f.Tag == k {
				ok = true
				break
			}
		}
		if !ok && f.Critical {
			return &UnsupportedError{What: fmt.Sprintf("%s has an unknown critical field %d", what, f.Tag)}
		}
	}
	return nil
}

// Get returns the value of a field.
func (b *Body) Get(tag uint16) ([]byte, bool) {
	for _, f := range b.Fields {
		if f.Tag == tag {
			return f.Value, true
		}
		if f.Tag > tag {
			break
		}
	}
	return nil, false
}

// Has reports whether a field is present.
func (b *Body) Has(tag uint16) bool { _, ok := b.Get(tag); return ok }

func (b *Body) need(tag uint16) ([]byte, error) {
	v, ok := b.Get(tag)
	if !ok {
		return nil, Malformed("required field %d is absent", tag)
	}
	return v, nil
}

func (b *Body) fixed(tag uint16, n int) ([]byte, error) {
	v, err := b.need(tag)
	if err != nil {
		return nil, err
	}
	if len(v) != n {
		return nil, Malformed("field %d has %d bytes, want %d", tag, len(v), n)
	}
	return v, nil
}

// U64 reads a required u64 field.
func (b *Body) U64(tag uint16) (uint64, error) {
	v, err := b.fixed(tag, 8)
	if err != nil {
		return 0, err
	}
	return binary.BigEndian.Uint64(v), nil
}

// I64 reads a required i64 field.
func (b *Body) I64(tag uint16) (int64, error) {
	v, err := b.U64(tag)
	return int64(v), err
}

// ID reads a required 16-byte identifier.
func (b *Body) ID(tag uint16) (ID, error) {
	var id ID
	v, err := b.fixed(tag, 16)
	copy(id[:], v)
	return id, err
}

// Digest reads a required 32-byte digest or key.
func (b *Body) Digest(tag uint16) (Digest, error) {
	var d Digest
	v, err := b.fixed(tag, 32)
	copy(d[:], v)
	return d, err
}

// Sig reads a required 64-byte signature.
func (b *Body) Sig(tag uint16) ([]byte, error) { return b.fixed(tag, 64) }

// Bytes reads a required raw field.
func (b *Body) Bytes(tag uint16) ([]byte, error) { return b.need(tag) }

// Text reads a required UTF-8 field.
func (b *Body) Text(tag uint16) (string, error) {
	v, err := b.need(tag)
	if err != nil {
		return "", err
	}
	if !utf8.Valid(v) {
		return "", Malformed("field %d is not UTF-8", tag)
	}
	return string(v), nil
}

// List reads a required list field.
func (b *Body) List(tag uint16) ([][]byte, error) {
	v, err := b.need(tag)
	if err != nil {
		return nil, err
	}
	return ParseList(v)
}

// Nested reads a required nested body.
func (b *Body) Nested(tag uint16) (*Body, error) {
	v, err := b.need(tag)
	if err != nil {
		return nil, err
	}
	return parseBody(v, b.depth+1)
}

// BodyList reads a required list of nested bodies.
func (b *Body) BodyList(tag uint16) ([]*Body, error) {
	items, err := b.List(tag)
	if err != nil {
		return nil, err
	}
	out := make([]*Body, 0, len(items))
	for _, it := range items {
		nb, err := parseBody(it, b.depth+1)
		if err != nil {
			return nil, err
		}
		out = append(out, nb)
	}
	return out, nil
}

// SubBody parses bytes held in a field as a body one level below b.
func (b *Body) SubBody(v []byte) (*Body, error) { return parseBody(v, b.depth+1) }

// ParseList decodes the list form. The count is bounded before any
// allocation; the items must consume the value exactly.
func ParseList(v []byte) ([][]byte, error) {
	if len(v) < 4 {
		return nil, Malformed("list shorter than its count")
	}
	n := binary.BigEndian.Uint32(v)
	if n > MaxListItems {
		return nil, Malformed("list of %d items exceeds %d", n, MaxListItems)
	}
	if uint64(n) > uint64(len(v)-4)/4 {
		return nil, Malformed("list count %d exceeds what %d bytes can hold", n, len(v))
	}
	out := make([][]byte, 0, n)
	off := 4
	for i := uint32(0); i < n; i++ {
		if len(v)-off < 4 {
			return nil, Malformed("list item %d truncated", i)
		}
		l := binary.BigEndian.Uint32(v[off:])
		off += 4
		if uint64(l) > uint64(len(v)-off) {
			return nil, Malformed("list item %d length %d exceeds what remains", i, l)
		}
		out = append(out, v[off:off+int(l)])
		off += int(l)
	}
	if off != len(v) {
		return nil, Malformed("list has %d trailing bytes", len(v)-off)
	}
	return out, nil
}

// ID is a 16-byte identifier.
type ID [16]byte

// Digest is a 32-byte BLAKE3 digest or Ed25519 public key.
type Digest [32]byte

// IsZero reports whether every byte is zero.
func (id ID) IsZero() bool { return id == ID{} }

// Encoding helpers, used by tests and the known-answer vectors.

// AppendField appends one critical field.
func AppendField(dst []byte, tag uint16, value []byte) []byte {
	dst = binary.BigEndian.AppendUint16(dst, 0x8000|tag)
	dst = binary.BigEndian.AppendUint32(dst, uint32(len(value)))
	return append(dst, value...)
}

// EncodeU64 encodes the u64 form.
func EncodeU64(v uint64) []byte { return binary.BigEndian.AppendUint64(nil, v) }

// EncodeList encodes the list form.
func EncodeList(items ...[]byte) []byte {
	out := binary.BigEndian.AppendUint32(nil, uint32(len(items)))
	for _, it := range items {
		out = binary.BigEndian.AppendUint32(out, uint32(len(it)))
		out = append(out, it...)
	}
	return out
}
