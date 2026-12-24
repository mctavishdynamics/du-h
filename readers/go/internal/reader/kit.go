package reader

import (
	"bytes"
	"encoding/base64"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"os"
	"strings"

	"filippo.io/age"
	"golang.org/x/term"
	"lukechampine.com/blake3"

	"du-h/readers/go/internal/wire"
)

const (
	kitBegin = "-----BEGIN DRIVE RECOVERY KEY-----"
	kitEnd   = "-----END DRIVE RECOVERY KEY-----"
)

// Kit is a parsed recovery kit (section 12).
type Kit struct {
	VaultID        wire.ID
	TrustAnchor    wire.Digest
	RecoveryEpoch  uint64
	Identity       *age.X25519Identity
	FormatVersions []uint64
	LocationHints  []string
	CreatedAt      uint64
	Bootstrap      []byte // the bootstrap record, nil in older kits
}

// LoadKit reads a kit file, and a passphrase file when the kit is protected.
func LoadKit(path, passphrasePath string) (*Kit, error) {
	raw, err := os.ReadFile(path)
	if err != nil {
		return nil, Fail(Usage, "cannot read the kit file: %v", err)
	}
	text := string(raw)
	b := strings.Index(text, kitBegin)
	e := strings.Index(text, kitEnd)
	if b < 0 || e < b {
		return nil, Fail(WrongKey, "the kit file holds no key block between %q and %q", kitBegin, kitEnd)
	}
	block := strings.Map(func(r rune) rune {
		switch r {
		case ' ', '\t', '\r', '\n', '\v', '\f':
			return -1
		}
		return r
	}, text[b+len(kitBegin):e])
	data, err := base64.StdEncoding.Strict().DecodeString(block)
	if err != nil || len(data) < 1+16 {
		return nil, Fail(WrongKey, "the recovery key block is damaged or mistyped: it is not valid base64 of a key block")
	}
	payload := data[:len(data)-16]
	sum := blake3.Sum256(payload)
	if !bytes.Equal(sum[:16], data[len(data)-16:]) {
		return nil, Fail(WrongKey, "the recovery key block is damaged or mistyped: its checksum does not match")
	}
	protection, body := payload[0], payload[1:]
	switch protection {
	case 0:
	case 1:
		pass, err := readPassphrase(passphrasePath)
		if err != nil {
			return nil, err
		}
		id, err := age.NewScryptIdentity(pass)
		if err != nil {
			return nil, Fail(WrongKey, "the passphrase cannot be used: %v", err)
		}
		r, err := age.Decrypt(bytes.NewReader(body), id)
		var no *age.NoIdentityMatchError
		if err != nil && !errors.As(err, &no) {
			return nil, Fail(Unsupported, "the passphrase was not tried: %v", err)
		}
		if err != nil {
			return nil, Fail(WrongKey, "the passphrase does not open the kit")
		}
		body, err = io.ReadAll(r)
		if err != nil {
			return nil, Fail(WrongKey, "the passphrase does not open the kit")
		}
	default:
		return nil, Fail(Unsupported, "the kit uses protection %d, which this reader does not know", protection)
	}
	return parseKitBody(body)
}

// readPassphrase takes the first line of the file, or asks on the terminal.
func readPassphrase(path string) (string, error) {
	if path == "" {
		in := int(os.Stdin.Fd())
		if !term.IsTerminal(in) {
			return "", Fail(Usage, "the kit is protected by a passphrase; give --passphrase-file")
		}
		fmt.Fprint(os.Stderr, "Passphrase of the recovery kit: ")
		line, err := term.ReadPassword(in)
		fmt.Fprintln(os.Stderr)
		if err != nil {
			return "", Fail(Usage, "cannot read the passphrase: %v", err)
		}
		return string(line), nil
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		return "", Fail(Usage, "cannot read the passphrase file: %v", err)
	}
	line, _, _ := strings.Cut(string(raw), "\n")
	return strings.TrimSuffix(line, "\r"), nil
}

func parseKitBody(b []byte) (*Kit, error) {
	bad := func(err error) error {
		var u *wire.UnsupportedError
		if errors.As(err, &u) {
			return Fail(Unsupported, "kit: %v", err)
		}
		return Fail(WrongKey, "the kit body is damaged: %v", err)
	}
	body, err := wire.ParseBody(b)
	if err != nil {
		return nil, bad(err)
	}
	if err := body.CheckKnown("kit body", 1, 2, 3, 4, 5, 6, 7, 8, 9); err != nil {
		return nil, bad(err)
	}
	kf, err := body.U64(1)
	if err != nil {
		return nil, bad(err)
	}
	if kf != 1 {
		return nil, Fail(Unsupported, "kit format version %d; this reader knows kit format 1", kf)
	}
	k := &Kit{}
	if k.VaultID, err = body.ID(2); err != nil {
		return nil, bad(err)
	}
	if k.TrustAnchor, err = body.Digest(3); err != nil {
		return nil, bad(err)
	}
	if k.RecoveryEpoch, err = body.U64(4); err != nil {
		return nil, bad(err)
	}
	idText, err := body.Bytes(5)
	if err != nil {
		return nil, bad(err)
	}
	if k.Identity, err = age.ParseX25519Identity(strings.TrimSpace(string(idText))); err != nil {
		return nil, Fail(WrongKey, "the recovery identity of the kit is damaged: %v", err)
	}
	items, err := body.List(6)
	if err != nil {
		return nil, bad(err)
	}
	for _, it := range items {
		if len(it) != 8 {
			return nil, bad(wire.Malformed("kit format version item of %d bytes", len(it)))
		}
		k.FormatVersions = append(k.FormatVersions, binary.BigEndian.Uint64(it))
	}
	if items, err = body.List(7); err != nil {
		return nil, bad(err)
	}
	for _, it := range items {
		k.LocationHints = append(k.LocationHints, string(it))
	}
	if k.CreatedAt, err = body.U64(8); err != nil {
		return nil, bad(err)
	}
	if body.Has(9) {
		if k.Bootstrap, err = body.Bytes(9); err != nil {
			return nil, bad(err)
		}
	}
	return k, nil
}
