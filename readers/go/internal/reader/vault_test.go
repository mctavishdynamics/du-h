package reader

import (
	"bytes"
	"crypto/ed25519"
	"crypto/rand"
	"encoding/base64"
	"encoding/binary"
	"encoding/hex"
	"io"
	"os"
	"path/filepath"
	"testing"

	"filippo.io/age"

	"du-h/readers/go/internal/wire"
)

// A small writer of docs/ARCHIVE-FORMAT.md for tests: it builds vaults that
// the fixture corpus does not hold.

type field struct {
	tag uint16
	val []byte
}

func fields(fs ...field) []byte {
	var b []byte
	for _, f := range fs {
		b = wire.AppendField(b, f.tag, f.val)
	}
	return b
}

func num(tag uint16, v uint64) field { return field{tag, wire.EncodeU64(v)} }

func signRecord(typ uint8, body []byte, keys ...ed25519.PrivateKey) []byte {
	raw := []byte("DRVREC\r\n")
	raw = binary.BigEndian.AppendUint16(raw, 1)
	raw = append(raw, typ, 0)
	raw = binary.BigEndian.AppendUint32(raw, uint32(len(body)))
	raw = append(raw, body...)
	msg := append([]byte("drive-archive:"+wire.TypeName(typ)+"\x00"), raw...)
	raw = append(raw, byte(len(keys)))
	for _, k := range keys {
		raw = append(raw, k.Public().(ed25519.PublicKey)...)
		raw = append(raw, ed25519.Sign(k, msg)...)
	}
	return raw
}

type device struct {
	id  wire.ID
	key ed25519.PrivateKey
}

func (d device) pub() []byte { return d.key.Public().(ed25519.PublicKey) }

type testVault struct {
	t        *testing.T
	store    string
	id       wire.ID
	owner    device // its signing key is also the trust anchor
	helper   device // may contribute, not manage
	stranger device // holds no grant
	scope    wire.ID
	root     wire.ID
	recovery *age.X25519Identity
	catalog  *age.X25519Identity
	boot     wire.Digest
	first    wire.ID
}

func newID() (id wire.ID) { _, _ = rand.Read(id[:]); return id }

func (v *testVault) must(err error) {
	v.t.Helper()
	if err != nil {
		v.t.Fatal(err)
	}
}

func (v *testVault) device() device {
	_, k, err := ed25519.GenerateKey(rand.Reader)
	v.must(err)
	return device{newID(), k}
}

func (v *testVault) identity() *age.X25519Identity {
	id, err := age.GenerateX25519Identity()
	v.must(err)
	return id
}

func (v *testVault) seal(plain []byte, to age.Recipient) []byte {
	var b bytes.Buffer
	w, err := age.Encrypt(&b, to)
	v.must(err)
	_, err = w.Write(plain)
	v.must(err)
	v.must(w.Close())
	return b.Bytes()
}

func (v *testVault) put(area, name string, raw []byte) {
	dir := filepath.Join(v.store, area)
	v.must(os.MkdirAll(dir, 0o755))
	v.must(os.WriteFile(filepath.Join(dir, name), raw, 0o644))
}

func (v *testVault) record(raw []byte) wire.Digest {
	id := newID()
	v.put(recordsArea+"/"+hex.EncodeToString(v.id[:]), hex.EncodeToString(id[:]), raw)
	return wire.Hash(raw)
}

// newVault writes a bootstrap for recovery epoch 1.
func newVault(t *testing.T) *testVault {
	v := &testVault{t: t, store: t.TempDir(), id: newID(), scope: newID(), root: newID(), first: newID()}
	v.owner, v.helper, v.stranger = v.device(), v.device(), v.device()
	v.recovery, v.catalog = v.identity(), v.identity()
	raw := signRecord(wire.TypeBootstrap, fields(
		field{1, v.id[:]}, field{2, v.owner.pub()}, field{3, []byte(v.recovery.Recipient().String())},
		num(4, 1), num(5, 1), field{6, v.first[:]}, field{7, []byte(NameKeyVersion1)}, num(8, 1000)), v.owner.key)
	v.put(bootstrapArea, hex.EncodeToString(v.id[:]), raw)
	v.boot = wire.Hash(raw)
	return v
}

// authority signs an authority entry with the owner key.
func (v *testVault) authority(kind uint64, content []byte) []byte {
	sig := ed25519.Sign(v.owner.key, append([]byte("drive-archive:authority:"+authorityKinds[kind]+"\x00"), content...))
	return fields(num(1, kind), field{2, content}, field{3, v.owner.pub()}, field{4, sig})
}

func (v *testVault) grant(d device, caps uint64) []byte {
	id := newID()
	return v.authority(1, fields(field{1, v.id[:]}, field{2, id[:]}, field{3, d.id[:]}, field{4, d.pub()},
		field{5, []byte(v.catalog.Recipient().String())}, field{6, v.scope[:]}, num(7, caps), num(8, 1), num(9, 0), num(10, 0), field{11, nil}))
}

func (v *testVault) pin(epoch uint64, id *age.X25519Identity) []byte {
	return v.authority(3, fields(field{1, v.id[:]}, num(2, epoch), field{3, []byte(id.Recipient().String())}))
}

type testRev struct {
	number    uint64
	epoch     uint64 // the access epoch, 0 = 1
	pred      wire.Digest
	by        device
	authority [][]byte
	manifests []wire.Digest
	ops       [][]byte
	roots     [][]byte
}

func (v *testVault) revision(r testRev) wire.Digest {
	id := newID()
	if r.number == 1 {
		id = v.first
	}
	if r.epoch == 0 {
		r.epoch = 1
	}
	var zero wire.ID
	var mans [][]byte
	for _, m := range r.manifests {
		mans = append(mans, append([]byte(nil), m[:]...))
	}
	body := fields(field{1, wire.EncodeList(r.ops...)})
	if r.roots != nil {
		body = wire.AppendField(body, 2, wire.EncodeList(r.roots...))
	}
	env := fields(num(1, 1), num(2, 1), field{3, v.seal([]byte(v.catalog.String()), v.recovery.Recipient())})
	cat := fields(field{1, v.scope[:]}, num(2, r.epoch), field{3, env})
	cats := [][]byte{cat}
	if r.by.id == v.helper.id { // only an owner device carries envelopes
		cats = nil
	}
	return v.record(signRecord(wire.TypeRevision, fields(
		field{1, v.id[:]}, field{2, id[:]}, num(3, r.number), field{4, r.pred[:]}, field{5, wire.EncodeList()},
		field{6, zero[:]}, field{7, r.by.id[:]}, field{8, v.scope[:]}, num(9, r.epoch), num(10, 1),
		field{11, wire.EncodeList(mans...)}, field{12, wire.EncodeList(r.authority...)}, field{13, wire.EncodeList(cats...)},
		num(15, 1000+r.number), field{16, v.seal(body, v.catalog.Recipient())}), r.by.key))
}

// begin writes revision 1: the grants of the owner and the helper, the root,
// and what the arguments add.
func (v *testVault) begin(authority, roots [][]byte) wire.Digest {
	return v.revision(testRev{number: 1, pred: v.boot, by: v.owner,
		authority: append([][]byte{v.grant(v.owner, capAll), v.grant(v.helper, CapRead|CapContribute)}, authority...),
		ops:       [][]byte{fields(num(1, 1), field{2, v.root[:]}, num(8, 0))}, roots: roots})
}

// version writes the segment and the manifest of a file version.
func (v *testVault) version(content string) (wire.ID, wire.Digest) {
	id, obj, key := newID(), newID(), v.identity()
	seg := signRecord(wire.TypeSegment, v.seal([]byte(content), key.Recipient()))
	v.put(objectsArea+"/"+hex.EncodeToString(v.id[:]), hex.EncodeToString(obj[:]), seg)
	sd, pd := wire.Hash(seg), wire.Hash([]byte(content))
	secret := fields(field{1, wire.EncodeList(fields(num(1, uint64(len(content))), field{2, pd[:]}))},
		num(2, uint64(len(content))), field{3, pd[:]}, num(4, 4096), field{5, pd[:]}, num(6, 7_000_000_000), field{7, nil})
	env := fields(num(1, 1), num(2, 1), field{3, v.seal([]byte(key.String()), v.recovery.Recipient())})
	return id, v.record(signRecord(wire.TypeManifest, fields(
		field{1, v.id[:]}, field{2, id[:]}, field{3, v.owner.id[:]}, field{4, v.scope[:]}, num(5, 1), num(6, 1),
		field{7, wire.EncodeList(fields(field{1, obj[:]}, num(2, uint64(len(seg))), field{3, sd[:]}))},
		field{8, wire.EncodeList(env)}, field{9, []byte(Algorithms)}, field{10, v.seal(secret, key.Recipient())}), v.owner.key))
}

func folderOp(id, parent wire.ID, name string, flags uint64) []byte {
	return fields(num(1, 2), field{2, id[:]}, field{3, parent[:]}, field{4, []byte(name)}, num(7, 5_000_000_000), num(8, flags))
}

func fileOp(id, parent wire.ID, name string, ver wire.ID, man wire.Digest) []byte {
	return fields(num(1, 3), field{2, id[:]}, field{3, parent[:]}, field{4, []byte(name)}, field{5, ver[:]}, field{6, man[:]}, num(8, 0))
}

func versionOp(id, ver wire.ID, man wire.Digest) []byte {
	return fields(num(1, 4), field{2, id[:]}, field{5, ver[:]}, field{6, man[:]}, num(8, 0))
}

func nodeOp(kind uint64, id wire.ID) []byte {
	return fields(num(1, kind), field{2, id[:]}, num(8, 0))
}

func storageRoot() []byte {
	id := newID()
	return fields(field{1, id[:]}, field{2, []byte("local")}, field{3, []byte("/mnt/second")})
}

// kit writes a kit file for a recovery epoch and identity.
func (v *testVault) kit(epoch uint64, id *age.X25519Identity, passphrase string) string {
	body := fields(num(1, 1), field{2, v.id[:]}, field{3, v.owner.pub()}, num(4, epoch), field{5, []byte(id.String())},
		field{6, wire.EncodeList(wire.EncodeU64(1))}, field{7, wire.EncodeList()}, num(8, 1000))
	payload := append([]byte{0}, body...)
	if passphrase != "" {
		r, err := age.NewScryptRecipient(passphrase)
		v.must(err)
		r.SetWorkFactor(10)
		payload = append([]byte{1}, v.seal(body, r)...)
	}
	sum := wire.Hash(payload)
	p := filepath.Join(v.t.TempDir(), "vault.kit")
	v.must(os.WriteFile(p, []byte(kitBegin+"\n"+base64.StdEncoding.EncodeToString(append(payload, sum[:16]...))+"\n"+kitEnd+"\n"), 0o600))
	return p
}

func (v *testVault) common() Common {
	return Common{KeyFile: v.kit(1, v.recovery, ""), Sources: []string{v.store}}
}

func (v *testVault) checkpoint(vault wire.ID, n uint64, d wire.Digest, by device, witnesses ...device) []byte {
	keys := []ed25519.PrivateKey{by.key}
	for _, w := range witnesses {
		keys = append(keys, w.key)
	}
	return signRecord(wire.TypeCheckpoint, fields(field{1, vault[:]}, num(2, n), field{3, d[:]}, num(4, 2000), field{5, by.id[:]}), keys...)
}

func (v *testVault) file(raw []byte) string {
	p := filepath.Join(v.t.TempDir(), "file")
	v.must(os.WriteFile(p, raw, 0o600))
	return p
}

// run runs a command and returns its outcome and output.
func run(f func(io.Writer) Outcome) (Outcome, string) {
	var b bytes.Buffer
	o := f(&b)
	return o, b.String()
}
