package reader

import (
	"bytes"
	"io/fs"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

// An object that cannot be read may be intact: it is never called damaged.
func TestUnreadableObjectIsInsufficientAccess(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("Windows knows no file that is closed by a mode")
	}
	if os.Getuid() == 0 {
		t.Skip("root reads every file")
	}
	from := filepath.Join("..", "..", "..", "..", "fixtures", "archives", "history")
	store := t.TempDir()
	if err := os.CopyFS(store, os.DirFS(filepath.Join(from, "store"))); err != nil {
		t.Fatal(err)
	}
	err := filepath.WalkDir(filepath.Join(store, "archive", "objects"), func(p string, d fs.DirEntry, err error) error {
		if err == nil && d.Type().IsRegular() {
			err = os.Chmod(p, 0)
		}
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	c := Common{KeyFile: filepath.Join(from, "vault.kit"), Sources: []string{store}}
	for _, run := range []func(*bytes.Buffer) Outcome{
		func(b *bytes.Buffer) Outcome { return Verify(c, "/Documents/small.txt", false, b) },
		func(b *bytes.Buffer) Outcome {
			return RestoreCmd(c, RestoreOptions{Output: t.TempDir(), Path: "/Documents/small.txt"}, b)
		},
	} {
		var out bytes.Buffer
		if o := run(&out); o != InsufficientAccess {
			t.Errorf("exit %d, want %d\n%s", o, InsufficientAccess, out.String())
		}
		if s := out.String(); strings.Contains(s, "authentication") || !strings.Contains(s, "run the same command again") {
			t.Errorf("wrong words:\n%s", s)
		}
	}
}
