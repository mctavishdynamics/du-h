package reader

import (
	"bytes"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func history() Common {
	dir := filepath.Join("..", "..", "..", "..", "fixtures", "archives", "history")
	return Common{KeyFile: filepath.Join(dir, "vault.kit"), Sources: []string{filepath.Join(dir, "store")}}
}

func restoreHistory(t *testing.T, want Outcome, o RestoreOptions, c Common) string {
	t.Helper()
	var out bytes.Buffer
	if got := RestoreCmd(c, o, &out); got != want {
		t.Fatalf("exit %d, want %d\n%s", got, want, out.String())
	}
	return out.String()
}

func TestNewerStateFollowsTheCollisionPolicy(t *testing.T) {
	old := history()
	old.Revision = 15
	for policy, want := range map[string]Outcome{"skip": IncompleteRestore, "overwrite": Complete, "keep-both": Complete} {
		o := RestoreOptions{Output: t.TempDir(), CurrentOnly: true, Collision: policy}
		restoreHistory(t, Complete, o, old)
		notes := filepath.Join(o.Output, "Documents", "notes.md")
		before, _ := os.ReadFile(notes)
		restoreHistory(t, want, o, history())
		after, _ := os.ReadFile(notes)
		if changed := !bytes.Equal(before, after); changed != (policy == "overwrite") {
			t.Errorf("%s: notes.md changed: %v", policy, changed)
		}
		_, err := os.Stat(filepath.Join(o.Output, "Documents", "notes ~1.md"))
		if (err == nil) != (policy == "keep-both") {
			t.Errorf("%s: notes ~1.md: %v", policy, err)
		}
	}
}

func TestChangedFileIsReported(t *testing.T) {
	o := RestoreOptions{Output: t.TempDir()}
	restoreHistory(t, Complete, o, history())
	large := filepath.Join(o.Output, "Photos", "large.bin")
	if err := os.WriteFile(large, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	if s := restoreHistory(t, IncompleteRestore, o, history()); !strings.Contains(s, "--collision overwrite replaces it") {
		t.Errorf("wrong words:\n%s", s)
	}
	o.Collision = "overwrite"
	restoreHistory(t, Complete, o, history())
	if fi, err := os.Stat(large); err != nil || fi.Size() == 0 {
		t.Errorf("not replaced: %v", err)
	}
}

func TestRefusedFolderIsIncomplete(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("Windows knows no folder that is closed by a mode")
	}
	if os.Getuid() == 0 {
		t.Skip("root writes everywhere")
	}
	o := RestoreOptions{Output: t.TempDir()}
	dir := filepath.Join(o.Output, "Documents")
	if err := os.Mkdir(dir, 0o555); err != nil {
		t.Fatal(err)
	}
	s := restoreHistory(t, IncompleteRestore, o, history())
	if !strings.Contains(s, "(31)") || !strings.Contains(s, "(30)") {
		t.Errorf("not both outcomes:\n%s", s)
	}
}

// The test binary runs itself on a small volume in a user namespace.
func TestFullDisk(t *testing.T) {
	if dir := os.Getenv("SMALL_VOLUME"); dir != "" {
		var out bytes.Buffer
		o := RestoreOptions{Output: dir}
		fmt.Println("exit", int(RestoreCmd(history(), o, &out)))
		o.IgnoreSpace = true
		fmt.Println("exit", int(RestoreCmd(history(), o, &out)))
		_ = os.Remove(filepath.Join(dir, "filler"))
		o.IgnoreSpace = false
		fmt.Println("exit", int(RestoreCmd(history(), o, &out)))
		fmt.Println(out.String())
		return
	}
	dir := t.TempDir()
	cmd := exec.Command("unshare", "-rm", "sh", "-c",
		`mount -t tmpfs -o size=1m none "$1" && head -c 900k /dev/zero > "$1/filler" && SMALL_VOLUME="$1" "$2" -test.run '^TestFullDisk$' -test.v`, "sh", dir, os.Args[0])
	b, err := cmd.Output() // progress goes to standard error
	if err != nil {
		t.Skipf("no user namespaces here: %v", err)
	}
	s := string(b)
	if !strings.Contains(s, "exit 31\nexit 30\nexit 0\n") {
		t.Errorf("wrong exits:\n%s", s)
	}
	if n := strings.Count(s, "the disk is full; free space"); n != 1 {
		t.Errorf("%d messages of a full disk, want 1:\n%s", n, s)
	}
}
