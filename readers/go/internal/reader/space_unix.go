//go:build linux || darwin || freebsd

package reader

import (
	"errors"
	"syscall"
)

// freeSpace is what this user can still write on the volume of dir.
func freeSpace(dir string) (uint64, bool) {
	var st syscall.Statfs_t
	if err := syscall.Statfs(dir, &st); err != nil {
		return 0, false
	}
	return uint64(st.Bavail) * uint64(st.Bsize), true
}

func diskFull(err error) bool {
	return errors.Is(err, syscall.ENOSPC) || errors.Is(err, syscall.EDQUOT)
}

// stopsRestore tells a write error that every later file meets as well.
func stopsRestore(err error) bool {
	return diskFull(err) || errors.Is(err, syscall.EROFS)
}
