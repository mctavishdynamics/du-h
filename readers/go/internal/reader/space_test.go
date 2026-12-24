//go:build linux || darwin || freebsd || windows

package reader

import "testing"

func TestTheFreeSpaceIsKnown(t *testing.T) {
	if free, ok := freeSpace(t.TempDir()); !ok || free == 0 {
		t.Fatalf("free %d, known %v", free, ok)
	}
}
