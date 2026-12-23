// Package names implements the name rules of docs/ARCHIVE-FORMAT.md
// section 13 and the destination name rules of section 15.
package names

import (
	"bytes"
	_ "embed"
	"strconv"
	"strings"
	"unicode/utf8"

	"golang.org/x/text/unicode/norm"
)

//go:embed CaseFolding-16.0.0-CS.txt
var caseFoldingData string

// fold maps a code point to its simple case folding (statuses C and S of
// CaseFolding.txt of Unicode 16.0.0, the version that the name key version
// nfc-simple-fold/icu4x-2/unicode-16.0.0 names).
var fold = parseFolding(caseFoldingData)

func parseFolding(data string) map[rune]rune {
	m := map[rune]rune{}
	for _, line := range strings.Split(data, "\n") {
		if line == "" || line[0] == '#' {
			continue
		}
		parts := strings.Split(line, ";")
		if len(parts) < 3 {
			continue
		}
		st := strings.TrimSpace(parts[1])
		if st != "C" && st != "S" {
			continue
		}
		from, err1 := strconv.ParseUint(strings.TrimSpace(parts[0]), 16, 32)
		to, err2 := strconv.ParseUint(strings.TrimSpace(parts[2]), 16, 32)
		if err1 != nil || err2 != nil {
			panic("bad CaseFolding line: " + line)
		}
		m[rune(from)] = rune(to)
	}
	return m
}

// SimpleFold applies Unicode simple case folding without any locale.
func SimpleFold(s string) string {
	var b strings.Builder
	for _, r := range s {
		if f, ok := fold[r]; ok {
			r = f
		}
		b.WriteRune(r)
	}
	return b.String()
}

// NormVersion is the Unicode version of the NFC tables of golang.org/x/text
// in this build. The name key version names 16.0.0.
var NormVersion = norm.Version

// CollisionKey is NFC, then simple case folding (section 13).
func CollisionKey(name []byte) string {
	return SimpleFold(norm.NFC.String(string(name)))
}

// Valid reports whether a stored name is valid (section 13), and why not.
func Valid(name []byte) (bool, string) {
	switch {
	case len(name) == 0:
		return false, "the name is empty"
	case len(name) > 255:
		return false, "the name is longer than 255 bytes"
	case !utf8.Valid(name):
		return false, "the name is not valid UTF-8"
	case bytes.IndexByte(name, '/') >= 0:
		return false, "the name holds a slash"
	case bytes.IndexByte(name, 0) >= 0:
		return false, "the name holds a NUL"
	case string(name) == "." || string(name) == "..":
		return false, "the name is . or .."
	}
	return true, ""
}

// SplitExt splits a name at the last period that is not the first
// character (section 15).
func SplitExt(name string) (base, ext string) {
	i := strings.LastIndexByte(name, '.')
	if i <= 0 {
		return name, ""
	}
	return name[:i], name[i:]
}

var reserved = map[string]bool{"CON": true, "PRN": true, "AUX": true, "NUL": true}

func init() {
	for _, d := range []string{"1", "2", "3", "4", "5", "6", "7", "8", "9", "¹", "²", "³"} {
		reserved["COM"+d] = true
		reserved["LPT"+d] = true
	}
}

// WindowsName applies the Windows rules of section 15.
func WindowsName(name string) string {
	var b strings.Builder
	for _, r := range name {
		switch {
		case r < 32, strings.ContainsRune(`<>:"/\|?*`, r):
			b.WriteByte('_')
		default:
			b.WriteRune(r)
		}
	}
	s := b.String()
	if strings.HasSuffix(s, ".") || strings.HasSuffix(s, " ") {
		s = s[:len(s)-1] + "_"
	}
	stem := s
	rest := ""
	if i := strings.IndexByte(s, '.'); i >= 0 {
		stem, rest = s[:i], s[i:]
	}
	if reserved[asciiUpper(stem)] {
		s = stem + "_" + rest
	}
	return s
}

func asciiUpper(s string) string {
	b := []byte(s)
	for i, c := range b {
		if c >= 'a' && c <= 'z' {
			b[i] = c - 32
		}
	}
	return string(b)
}

// WithSuffix inserts " ~N" before the extension.
func WithSuffix(name string, n int) string {
	base, ext := SplitExt(name)
	return join(base, " ~"+strconv.Itoa(n), ext)
}

// RetainedName is "<base> (rev N)<ext>".
func RetainedName(name string, rev uint64) string {
	base, ext := SplitExt(name)
	return join(base, " (rev "+strconv.FormatUint(rev, 10)+")", ext)
}

// maxBytes is the longest name that a volume takes.
const maxBytes = 255

// join makes one name of at most 255 bytes. The base gives up whole
// characters from its end until one is left; after that the extension does.
func join(base, suffix, ext string) string {
	over := len(base) + len(suffix) + len(ext) - maxBytes
	for over > 0 {
		part := &base
		_, n := utf8.DecodeLastRuneInString(base)
		if n == len(base) {
			part = &ext
			if _, n = utf8.DecodeLastRuneInString(ext); n == 0 {
				break
			}
		}
		*part = (*part)[:len(*part)-n]
		over -= n
	}
	return base + suffix + ext
}
