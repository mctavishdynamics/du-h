package reader

import (
	"fmt"
	"os"
	"testing"
	"time"

	"golang.org/x/sys/unix"
)

// The owner types the passphrase on a terminal, and it is not echoed.
func TestPassphraseFromTheTerminal(t *testing.T) {
	master, err := os.OpenFile("/dev/ptmx", os.O_RDWR|unix.O_NOCTTY, 0)
	if err != nil {
		t.Skipf("no pseudo-terminal: %v", err)
	}
	defer master.Close()
	if err := unix.IoctlSetPointerInt(int(master.Fd()), unix.TIOCSPTLCK, 0); err != nil {
		t.Fatal(err)
	}
	n, err := unix.IoctlGetInt(int(master.Fd()), unix.TIOCGPTN)
	if err != nil {
		t.Fatal(err)
	}
	slave, err := os.OpenFile(fmt.Sprintf("/dev/pts/%d", n), os.O_RDWR|unix.O_NOCTTY, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer slave.Close()
	stdin := os.Stdin
	os.Stdin = slave
	defer func() { os.Stdin = stdin }()
	go func() {
		// Type only once the echo is off.
		for i := 0; i < 500; i++ {
			s, err := unix.IoctlGetTermios(int(slave.Fd()), unix.TCGETS)
			if err == nil && s.Lflag&unix.ECHO == 0 {
				break
			}
			time.Sleep(10 * time.Millisecond)
		}
		master.WriteString("correct horse battery\n")
	}()
	if _, err := LoadKit("../../../../fixtures/archives/kit-passphrase/vault.kit", ""); err != nil {
		t.Fatal(err)
	}
}
