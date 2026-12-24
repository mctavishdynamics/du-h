//go:build windows

package reader

import (
	"errors"
	"path/filepath"
	"syscall"
	"unsafe"
)

var diskFree = syscall.NewLazyDLL("kernel32.dll").NewProc("GetDiskFreeSpaceExW")

// freeSpace is what this user can still write on the volume of dir.
func freeSpace(dir string) (uint64, bool) {
	abs, err := filepath.Abs(dir)
	if err != nil {
		return 0, false
	}
	name, err := syscall.UTF16PtrFromString(abs)
	if err != nil {
		return 0, false
	}
	var free uint64
	ok, _, _ := diskFree.Call(uintptr(unsafe.Pointer(name)), uintptr(unsafe.Pointer(&free)), 0, 0)
	return free, ok != 0
}

const (
	errWriteProtect   = syscall.Errno(19)
	errHandleDiskFull = syscall.Errno(39)
	errDiskFull       = syscall.Errno(112)
	errDiskQuota      = syscall.Errno(1295)
)

func diskFull(err error) bool {
	return errors.Is(err, errDiskFull) || errors.Is(err, errHandleDiskFull) || errors.Is(err, errDiskQuota)
}

// stopsRestore tells a write error that every later file meets as well.
func stopsRestore(err error) bool {
	return diskFull(err) || errors.Is(err, errWriteProtect)
}
