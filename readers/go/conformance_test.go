package conformance_test

import (
	"bytes"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"sort"
	"strings"
	"testing"
	"unicode"

	"lukechampine.com/blake3"
)

// fixturesDir is the shared fixture directory of every reader.
var fixturesDir = filepath.Join("..", "..", "fixtures")

var binary string

func TestMain(m *testing.M) {
	dir, err := os.MkdirTemp("", "drive-recover-go-bin-")
	if err != nil {
		panic(err)
	}
	binary = filepath.Join(dir, "drive-recover-go")
	if runtime.GOOS == "windows" {
		binary += ".exe"
	}
	// A reader that was built elsewhere, for a system without the compiler.
	if built := os.Getenv("DRIVE_TEST_GO_READER"); built != "" {
		binary = built
	} else if out, err := exec.Command("go", "build", "-o", binary, "./cmd/drive-recover-go").CombinedOutput(); err != nil {
		os.Stderr.Write(out)
		panic(err)
	}
	code := m.Run()
	os.RemoveAll(dir)
	os.Exit(code)
}

type fixtureCase struct {
	Name        string   `json:"name"`
	Description string   `json:"description"`
	Command     string   `json:"command"`
	Args        []string `json:"args"`
	Repeat      int      `json:"repeat"`
	Setup       []struct {
		Symlink string `json:"symlink"`
		Target  string `json:"target"`
	} `json:"setup"`
	Expect struct {
		Exit           int                `json:"exit"`
		StdoutContains string             `json:"stdoutContains"`
		Files          map[string]*string `json:"files"`
		Absent         []string           `json:"absent"`
		NameMap        []struct {
			OriginalName string `json:"originalName"`
			WrittenPath  string `json:"writtenPath"`
		} `json:"nameMap"`
		OutsideEmpty   bool                       `json:"outsideEmpty"`
		StdoutExcludes string                     `json:"stdoutExcludes"`
		JSON           map[string]json.RawMessage `json:"json"`
	} `json:"expect"`
}

func TestConformance(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(fixturesDir, "manifest.json"))
	if err != nil {
		t.Fatal(err)
	}
	var man struct {
		Format string        `json:"format"`
		Cases  []fixtureCase `json:"cases"`
	}
	if err := json.Unmarshal(raw, &man); err != nil {
		t.Fatal(err)
	}
	if man.Format != "drive-reader-fixtures/1" {
		t.Fatalf("unknown fixture format %q", man.Format)
	}
	absFixtures, _ := filepath.Abs(fixturesDir)
	for _, c := range man.Cases {
		t.Run(c.Name, func(t *testing.T) {
			if runtime.GOOS == "windows" && c.Name == "names-control-restore" {
				t.Skip("Windows has no name with a control character")
			}
			tmp := t.TempDir()
			output := filepath.Join(tmp, "output")
			outside := filepath.Join(tmp, "outside")
			if err := os.Mkdir(output, 0o755); err != nil {
				t.Fatal(err)
			}
			if err := os.Mkdir(outside, 0o755); err != nil {
				t.Fatal(err)
			}
			subst := func(s string) string {
				return strings.NewReplacer("{output}", output, "{outside}", outside).Replace(s)
			}
			for _, st := range c.Setup {
				if st.Symlink != "" {
					if err := os.Symlink(subst(st.Target), filepath.Join(output, st.Symlink)); err != nil {
						t.Fatal(err)
					}
				}
			}
			args := []string{c.Command}
			for _, a := range c.Args {
				args = append(args, subst(a))
			}
			repeat := c.Repeat
			if repeat < 1 {
				repeat = 1
			}
			var combined []byte
			var exit int
			for i := 0; i < repeat; i++ {
				cmd := exec.Command(binary, args...)
				cmd.Dir = absFixtures
				var buf bytes.Buffer
				cmd.Stdout = &buf
				cmd.Stderr = &buf
				err := cmd.Run()
				exit = 0
				var ee *exec.ExitError
				if errors.As(err, &ee) {
					exit = ee.ExitCode()
				} else if err != nil {
					t.Fatal(err)
				}
				combined = buf.Bytes()
				if i < repeat-1 && exit != c.Expect.Exit {
					t.Errorf("run %d: exit %d, want %d\n%s", i+1, exit, c.Expect.Exit, combined)
				}
			}
			text := string(combined)
			if exit != c.Expect.Exit {
				t.Errorf("exit %d, want %d\n%s", exit, c.Expect.Exit, text)
			}
			if strings.ContainsFunc(text, func(r rune) bool { return r != '\n' && unicode.IsControl(r) }) {
				t.Errorf("control characters in the output\n%q", text)
			}
			if s := c.Expect.StdoutContains; s != "" && !strings.Contains(text, s) {
				t.Errorf("output lacks %q\n%s", s, text)
			}
			if s := c.Expect.StdoutExcludes; s != "" && strings.Contains(text, s) {
				t.Errorf("output holds %q\n%s", s, text)
			}
			for p, want := range c.Expect.JSON {
				got, err := os.ReadFile(filepath.Join(output, p))
				if err == nil {
					err = sameJSON(got, want)
				}
				if err != nil {
					t.Errorf("%s: %v\n%s", p, err, text)
				}
			}
			if c.Expect.Files != nil {
				got := regularFiles(t, output)
				var want []string
				for p := range c.Expect.Files {
					want = append(want, p)
				}
				sort.Strings(want)
				if strings.Join(got, "\n") != strings.Join(want, "\n") {
					t.Errorf("files under the output:\n got  %q\n want %q", got, want)
				}
				for p, d := range c.Expect.Files {
					if d == nil {
						continue
					}
					data, err := os.ReadFile(filepath.Join(output, p))
					if err != nil {
						continue
					}
					sum := blake3.Sum256(data)
					if h := hex.EncodeToString(sum[:]); h != *d {
						t.Errorf("%s: digest %s, want %s", p, h, *d)
					}
				}
			}
			for _, p := range c.Expect.Absent {
				if _, err := os.Lstat(filepath.Join(output, p)); err == nil {
					t.Errorf("%s exists but must be absent", p)
				}
			}
			if c.Expect.NameMap != nil {
				checkNameMap(t, output, c)
			}
			if c.Expect.OutsideEmpty {
				ents, err := os.ReadDir(outside)
				if err != nil || len(ents) != 0 {
					t.Errorf("the folder outside the output holds %d entries (%v)", len(ents), err)
				}
			}
			if t.Failed() {
				t.Logf("description: %s", c.Description)
			}
		})
	}
}

// sameJSON compares two JSON documents without their top-level freshness
// field, which is text for people. Numbers compare by their exact digits.
func sameJSON(got, want []byte) error {
	parse := func(raw []byte) (any, error) {
		dec := json.NewDecoder(bytes.NewReader(raw))
		dec.UseNumber()
		var v any
		if err := dec.Decode(&v); err != nil {
			return nil, err
		}
		if _, err := dec.Token(); err != io.EOF {
			return nil, errors.New("data after the JSON document")
		}
		if m, ok := v.(map[string]any); ok {
			delete(m, "freshness")
		}
		return v, nil
	}
	g, err := parse(got)
	if err != nil {
		return err
	}
	w, err := parse(want)
	if err != nil {
		return fmt.Errorf("the expected document: %w", err)
	}
	if !reflect.DeepEqual(g, w) {
		gt, _ := json.MarshalIndent(g, "", " ")
		wt, _ := json.MarshalIndent(w, "", " ")
		return fmt.Errorf("the JSON documents differ\n got  %s\n want %s", gt, wt)
	}
	return nil
}

// regularFiles lists every regular file below root, excluding the journal
// folder, without following symbolic links.
func regularFiles(t *testing.T, root string) []string {
	var out []string
	err := filepath.WalkDir(root, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		rel, _ := filepath.Rel(root, p)
		if d.IsDir() && rel == ".drive-restore" {
			return filepath.SkipDir
		}
		if d.Type().IsRegular() {
			out = append(out, filepath.ToSlash(rel))
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	sort.Strings(out)
	return out
}

func checkNameMap(t *testing.T, output string, c fixtureCase) {
	raw, err := os.ReadFile(filepath.Join(output, "restore-name-map.json"))
	if err != nil {
		t.Errorf("name map: %v", err)
		return
	}
	var doc struct {
		Entries []map[string]string `json:"entries"`
	}
	if err := json.Unmarshal(raw, &doc); err != nil {
		t.Errorf("name map: %v", err)
		return
	}
	if len(doc.Entries) != len(c.Expect.NameMap) {
		t.Errorf("name map has %d entries, want %d\n%s", len(doc.Entries), len(c.Expect.NameMap), raw)
	}
	have := map[string]string{}
	for _, e := range doc.Entries {
		have[e["writtenPath"]] = e["originalName"]
		if e["originalNameBase64"] == "" {
			t.Errorf("name map entry %s lacks the original name bytes in base64", e["writtenPath"])
		}
	}
	for _, w := range c.Expect.NameMap {
		if got, ok := have[w.WrittenPath]; !ok || got != w.OriginalName {
			t.Errorf("name map: %s -> %q, want %q (present %v)", w.WrittenPath, got, w.OriginalName, ok)
		}
	}
}
