//go:build !(linux || darwin || freebsd || windows)

package reader

// The free space is not known here, and a full disk fails each file.
func freeSpace(string) (uint64, bool) { return 0, false }
func diskFull(error) bool             { return false }
func stopsRestore(error) bool         { return false }
