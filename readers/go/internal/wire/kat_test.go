package wire

import (
	"bytes"
	"crypto/ed25519"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"

	"filippo.io/edwards25519"
)

var katDir = filepath.Join("..", "..", "..", "..", "fixtures", "kat")

type vectors struct {
	Bootstrap struct {
		ArchiveFormat      uint64 `json:"archiveFormat"`
		CreatedAt          uint64 `json:"createdAt"`
		DigestHex          string `json:"digestHex"`
		File               string `json:"file"`
		FirstRevisionIDHex string `json:"firstRevisionIdHex"`
		Hex                string `json:"hex"`
		NameKeyVersion     string `json:"nameKeyVersion"`
		RecoveryEpoch      uint64 `json:"recoveryEpoch"`
		RecoveryRecipient  string `json:"recoveryRecipient"`
		VaultIDHex         string `json:"vaultIdHex"`
	} `json:"bootstrap"`
	Fields struct {
		Hex string `json:"hex"`
	} `json:"fields"`
	OwnerPublicHex   string            `json:"ownerPublicHex"`
	OwnerSeedHex     string            `json:"ownerSeedHex"`
	SignatureContext map[string]string `json:"signatureContext"`
}

func loadVectors(t *testing.T) *vectors {
	raw, err := os.ReadFile(filepath.Join(katDir, "vectors.json"))
	if err != nil {
		t.Fatal(err)
	}
	var v vectors
	if err := json.Unmarshal(raw, &v); err != nil {
		t.Fatal(err)
	}
	return &v
}

func unhex(t *testing.T, s string) []byte {
	b, err := hex.DecodeString(s)
	if err != nil {
		t.Fatal(err)
	}
	return b
}

func TestKATFields(t *testing.T) {
	v := loadVectors(t)
	want := unhex(t, v.Fields.Hex)
	var enc []byte
	enc = AppendField(enc, 1, EncodeU64(1))
	enc = AppendField(enc, 2, []byte("a"))
	enc = AppendField(enc, 3, EncodeList([]byte("x"), []byte("yz")))
	if !bytes.Equal(enc, want) {
		t.Fatalf("encoding %x, want %x", enc, want)
	}
	b, err := ParseBody(want)
	if err != nil {
		t.Fatal(err)
	}
	if err := b.CheckKnown("kat", 1, 2, 3); err != nil {
		t.Fatal(err)
	}
	for _, f := range b.Fields {
		if !f.Critical {
			t.Errorf("field %d is not critical", f.Tag)
		}
	}
	if n, _ := b.U64(1); n != 1 {
		t.Errorf("u64 = %d", n)
	}
	if s, _ := b.Text(2); s != "a" {
		t.Errorf("text = %q", s)
	}
	l, err := b.List(3)
	if err != nil || len(l) != 2 || string(l[0]) != "x" || string(l[1]) != "yz" {
		t.Errorf("list = %q, %v", l, err)
	}
	if err := b.CheckKnown("kat", 1, 2); err == nil {
		t.Error("an unknown critical field must make the body unsupported")
	}
}

func TestKATBootstrap(t *testing.T) {
	v := loadVectors(t)
	raw, err := os.ReadFile(filepath.Join(katDir, v.Bootstrap.File))
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(raw, unhex(t, v.Bootstrap.Hex)) {
		t.Fatal("bootstrap.rec differs from the hex of vectors.json")
	}
	pub := ed25519.NewKeyFromSeed(unhex(t, v.OwnerSeedHex)).Public().(ed25519.PublicKey)
	if hex.EncodeToString(pub) != v.OwnerPublicHex {
		t.Fatalf("owner public key %x, want %s", pub, v.OwnerPublicHex)
	}
	rec, err := ParseRecord(raw)
	if err != nil {
		t.Fatal(err)
	}
	if rec.Type != TypeBootstrap || len(rec.Sigs) != 1 {
		t.Fatalf("type %d with %d signatures", rec.Type, len(rec.Sigs))
	}
	if hex.EncodeToString(rec.Digest[:]) != v.Bootstrap.DigestHex {
		t.Errorf("digest %x, want %s", rec.Digest, v.Bootstrap.DigestHex)
	}
	ctx := unhex(t, v.SignatureContext["bootstrap"])
	if msg := rec.SignedMessage(); !bytes.HasPrefix(msg, ctx) || !bytes.Equal(msg[len(ctx):], raw[:16+len(rec.Body)]) {
		t.Error("signed message differs from context || header || body")
	}
	if hex.EncodeToString(rec.Sigs[0].Key[:]) != v.OwnerPublicHex || !rec.VerifySig(0) {
		t.Fatal("the bootstrap signature does not verify with the owner key")
	}
	// Ed25519 is deterministic: re-signing gives the exact bytes.
	priv := ed25519.NewKeyFromSeed(unhex(t, v.OwnerSeedHex))
	if !bytes.Equal(ed25519.Sign(priv, rec.SignedMessage()), rec.Sigs[0].Sig) {
		t.Error("re-signing does not reproduce the signature")
	}
	b, err := ParseBody(rec.Body)
	if err != nil {
		t.Fatal(err)
	}
	id, _ := b.ID(1)
	anchor, _ := b.Digest(2)
	rcp, _ := b.Text(3)
	ep, _ := b.U64(4)
	fv, _ := b.U64(5)
	first, _ := b.ID(6)
	nk, _ := b.Text(7)
	at, _ := b.U64(8)
	if hex.EncodeToString(id[:]) != v.Bootstrap.VaultIDHex || hex.EncodeToString(anchor[:]) != v.OwnerPublicHex ||
		rcp != v.Bootstrap.RecoveryRecipient || ep != v.Bootstrap.RecoveryEpoch || fv != v.Bootstrap.ArchiveFormat ||
		hex.EncodeToString(first[:]) != v.Bootstrap.FirstRevisionIDHex || nk != v.Bootstrap.NameKeyVersion || at != v.Bootstrap.CreatedAt {
		t.Error("bootstrap fields differ from the vector")
	}
	// Any changed byte of header or body breaks the signature.
	bad := append([]byte(nil), raw...)
	bad[40] ^= 1
	if r2, err := ParseRecord(bad); err == nil && r2.VerifySig(0) {
		t.Error("a changed body byte still verifies")
	}
}

func TestFrameRules(t *testing.T) {
	v := loadVectors(t)
	raw := unhex(t, v.Bootstrap.Hex)
	// Trailing bytes.
	if _, err := ParseRecord(append(append([]byte(nil), raw...), 0)); err == nil {
		t.Error("trailing bytes accepted")
	}
	// Unknown version names the version.
	v2 := append([]byte(nil), raw...)
	binary.BigEndian.PutUint16(v2[8:], 2)
	_, err := ParseRecord(v2)
	if u, ok := err.(*UnsupportedError); !ok || !bytes.Contains([]byte(u.Error()), []byte("version 2")) {
		t.Errorf("version 2: %v", err)
	}
	// Unknown type and non-zero flags are unsupported.
	for _, mut := range []func([]byte){func(b []byte) { b[10] = 99 }, func(b []byte) { b[11] = 1 }} {
		b := append([]byte(nil), raw...)
		mut(b)
		if _, err := ParseRecord(b); err == nil {
			t.Error("unsupported header accepted")
		} else if _, ok := err.(*UnsupportedError); !ok {
			t.Errorf("want unsupported, got %v", err)
		}
	}
	// Truncation.
	if _, err := ParseRecord(raw[:len(raw)-1]); err == nil {
		t.Error("truncated record accepted")
	}
}

func TestFieldBounds(t *testing.T) {
	cases := map[string][]byte{
		"descending":       append(AppendField(nil, 2, nil), AppendField(nil, 1, nil)...),
		"repeated":         append(AppendField(nil, 1, nil), AppendField(nil, 1, nil)...),
		"tag zero":         AppendField(nil, 0, nil),
		"length overrun":   {0x80, 1, 0, 0, 0, 9, 1},
		"truncated header": {0x80, 1, 0},
	}
	for name, b := range cases {
		if _, err := ParseBody(b); err == nil {
			t.Errorf("%s accepted", name)
		}
	}
	lists := map[string][]byte{
		"count too large": {0, 0, 0, 5, 0, 0, 0, 0},
		"over 2^20":       append([]byte{0, 0x10, 0, 1}, make([]byte, 4*(1<<20+1))...),
		"item overrun":    {0, 0, 0, 1, 0, 0, 0, 9},
		"trailing":        {0, 0, 0, 0, 7},
	}
	for name, b := range lists {
		if _, err := ParseList(b); err == nil {
			t.Errorf("list %s accepted", name)
		}
	}
	// Nesting deeper than 8 is malformed.
	inner := []byte{}
	for i := 0; i < 9; i++ {
		inner = AppendField(nil, 1, inner)
	}
	b, err := ParseBody(inner)
	if err != nil {
		t.Fatal(err)
	}
	var e error
	for i := 0; i < 9 && e == nil; i++ {
		b, e = b.Nested(1)
	}
	if e == nil {
		t.Error("nesting deeper than 8 accepted")
	}
	// Fixed-size forms.
	bb, _ := ParseBody(AppendField(nil, 1, []byte{1, 2, 3}))
	if _, err := bb.U64(1); err == nil {
		t.Error("u64 of 3 bytes accepted")
	}
}

func TestStrictSignatures(t *testing.T) {
	priv := ed25519.NewKeyFromSeed(bytes.Repeat([]byte{7}, 32))
	pub := priv.Public().(ed25519.PublicKey)
	msg := []byte("m")
	sig := ed25519.Sign(priv, msg)
	if !VerifyStrict(pub, msg, sig) {
		t.Fatal("a valid signature fails")
	}
	// Non-canonical S: S + L.
	l := []byte{0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
		0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10}
	s2 := append([]byte(nil), sig...)
	var carry uint16
	for i := 0; i < 32; i++ {
		x := uint16(s2[32+i]) + uint16(l[i]) + carry
		s2[32+i] = byte(x)
		carry = x >> 8
	}
	if VerifyStrict(pub, msg, s2) {
		t.Error("non-canonical S accepted")
	}
	// Small-order public key (the identity point) with R = identity, S = 0
	// satisfies the cofactorless equation for any message; strict rules
	// reject it.
	id := edwards25519.NewIdentityPoint().Bytes()
	forged := append(append([]byte(nil), id...), make([]byte, 32)...)
	if VerifyStrict(id, msg, forged) {
		t.Error("small-order key accepted")
	}
	if ed25519.Verify(id, msg, forged) {
		t.Log("crypto/ed25519 alone accepts this small-order forgery; VerifyStrict must reject it")
	}
	// Non-canonical encoding of a key: y + p for y = 1 (identity) is
	// rejected as small order anyway; check a non-canonical R of a valid
	// signature instead by flipping to an equivalent x-sign of x = 0.
	r := append([]byte(nil), sig...)
	r[31] ^= 0x80
	if VerifyStrict(pub, msg, r) {
		t.Error("a changed R accepted")
	}
}
