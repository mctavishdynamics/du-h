package names

import "testing"

func TestCollisionKey(t *testing.T) {
	same := [][2]string{
		{"file.txt", "FILE.txt"},
		{"café", "café"},
		{"Istanbul", "istanbul"},
		{"STRASSE", "strasse"},
		{"ẞ", "ß"}, // capital sharp s folds to ß (status S)
		{"K", "k"}, // Kelvin sign
	}
	for _, p := range same {
		if CollisionKey([]byte(p[0])) != CollisionKey([]byte(p[1])) {
			t.Errorf("%q and %q must collide", p[0], p[1])
		}
	}
	differ := [][2]string{
		{"İstanbul", "istanbul"}, // İ has only F and T foldings
		{"ıstanbul", "istanbul"}, // ı does not fold
		{"Test：1.jpg", "Test:1.jpg"},
		{"straße", "strasse"}, // ß -> ss is full folding only
	}
	for _, p := range differ {
		if CollisionKey([]byte(p[0])) == CollisionKey([]byte(p[1])) {
			t.Errorf("%q and %q must not collide", p[0], p[1])
		}
	}
}

func TestWindowsName(t *testing.T) {
	cases := map[string]string{
		"aux.c":               "aux_.c",
		"NUL.tar.gz":          "NUL_.tar.gz",
		"COM¹":                "COM¹_",
		"lpt9":                "lpt9_",
		"ends with a period.": "ends with a period_",
		"space ":              "space_",
		"a:b":                 "a_b",
		"q?<>|*\"\\\x01":      "q________",
		"Test：1.jpg":          "Test：1.jpg",
		"console":             "console",
		"COM0":                "COM0",
	}
	for in, want := range cases {
		if got := WindowsName(in); got != want {
			t.Errorf("WindowsName(%q) = %q, want %q", in, got, want)
		}
	}
}

func TestSuffixAndRetained(t *testing.T) {
	if got := WithSuffix("file.txt", 1); got != "file ~1.txt" {
		t.Error(got)
	}
	if got := WithSuffix(".bashrc", 2); got != ".bashrc ~2" {
		t.Error(got)
	}
	if got := RetainedName("notes.md", 15); got != "notes (rev 15).md" {
		t.Error(got)
	}
	if got := RetainedName("a.tar.gz", 3); got != "a.tar (rev 3).gz" {
		t.Error(got)
	}
}

func TestValid(t *testing.T) {
	for _, bad := range []string{"", ".", "..", "a/b", "nul\x00", "\xff\xfe", string(make([]byte, 256))} {
		if ok, _ := Valid([]byte(bad)); ok {
			t.Errorf("%q accepted", bad)
		}
	}
	for _, good := range []string{"a", "...", ".hidden", "café"} {
		if ok, why := Valid([]byte(good)); !ok {
			t.Errorf("%q refused: %s", good, why)
		}
	}
}

func TestFoldTable(t *testing.T) {
	if len(fold) < 1400 {
		t.Fatalf("only %d foldings loaded", len(fold))
	}
	t.Logf("NFC tables of golang.org/x/text: Unicode %s; case folding: Unicode 16.0.0", NormVersion)
}
