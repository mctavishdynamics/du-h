package conformance_test

import (
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
)

// TestOptions runs the reader binary on the fixture corpus with options that
// the shared manifest does not hold yet.
func TestOptions(t *testing.T) {
	arch := filepath.Join(fixturesDir, "archives")
	history := []string{"--key-file", filepath.Join(arch, "history", "vault.kit"), "--source", filepath.Join(arch, "history", "store")}
	notCheckpoint := filepath.Join(arch, "history", "head.txt")
	pass, err := os.ReadFile(filepath.Join(arch, "kit-passphrase", "passphrase.txt"))
	if err != nil {
		t.Fatal(err)
	}
	line := string(pass)
	for len(line) > 0 && (line[len(line)-1] == '\n' || line[len(line)-1] == '\r') {
		line = line[:len(line)-1]
	}
	lines := filepath.Join(t.TempDir(), "passphrase")
	if err := os.WriteFile(lines, []byte(line+"\r\nkept in the safe\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	output := t.TempDir()
	for _, c := range []struct {
		name string
		exit int
		args []string
	}{
		{"version is no identifier", 2, append([]string{"restore", "--output", output, "--version", "ab12"}, history...)},
		{"version zero", 2, append([]string{"restore", "--output", output, "--version", "0"}, history...)},
		{"revision above the head", 21, append([]string{"list", "--revision", "9999"}, history...)},
		{"checkpoint that does not parse", 22, append([]string{"inspect", "--checkpoint", notCheckpoint}, history...)},
		{"checkpoint of the head", 0, append([]string{"inspect", "--checkpoint", filepath.Join(arch, "history", "head.checkpoint")}, history...)},
		{"passphrase file with a second line", 0, []string{"inspect", "--key-file", filepath.Join(arch, "kit-passphrase", "vault.kit"),
			"--passphrase-file", lines, "--source", filepath.Join(arch, "history", "store")}},
	} {
		t.Run(c.name, func(t *testing.T) {
			out, err := exec.Command(binary, c.args...).CombinedOutput()
			exit := 0
			var ee *exec.ExitError
			if errors.As(err, &ee) {
				exit = ee.ExitCode()
			} else if err != nil {
				t.Fatal(err)
			}
			if exit != c.exit {
				t.Errorf("exit %d, want %d\n%s", exit, c.exit, out)
			}
		})
	}
}

func TestSameJSON(t *testing.T) {
	want := `{"a":[1,9007199254740993],"b":null,"freshness":"x"}`
	for got, same := range map[string]bool{
		`{"b":null, "a":[1,9007199254740993]}`:                    true,
		`{"b":null,"a":[1,9007199254740993],"freshness":"other"}`: true,
		`{"b":null,"a":[1,9007199254740992]}`:                     false,
		`{"b":null,"a":[9007199254740993,1]}`:                     false,
		`{"a":[1,9007199254740993]}`:                              false,
		`{"b":null,"a":[1,9007199254740993]} x`:                   false,
	} {
		if err := sameJSON([]byte(got), []byte(want)); (err == nil) != same {
			t.Errorf("%s: %v, want same %v", got, err, same)
		}
	}
}
