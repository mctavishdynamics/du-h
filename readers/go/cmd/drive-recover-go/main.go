// Command drive-recover-go is the independent second recovery reader of the
// drive archive, written in Go from docs/ARCHIVE-FORMAT.md.
package main

import (
	"flag"
	"fmt"
	"io"
	"os"
	"strconv"

	"du-h/readers/go/internal/reader"
)

type multi []string

func (m *multi) String() string     { return fmt.Sprint(*m) }
func (m *multi) Set(s string) error { *m = append(*m, s); return nil }

const usage = `usage: drive-recover-go <command> --key-file <kit> --source <dir> [--source <dir>...] [options]

commands:
  inspect          verify the bootstrap and history; report roots, lag, gaps and forks
  list             list folders, files, retained versions and trash
  verify           check every object of the selected versions (--full reads every byte)
  restore          restore into --output
  export-catalog   write the recovered catalog without content to --output

common options:
  --key-file <path>          the recovery kit (key material is accepted only as a file)
  --passphrase-file <path>   the passphrase of a protected kit
  --source <dir>             a storage root; repeatable
  --branch <hex>             8 or more digits of the digest of one head of a fork
  --revision <n>             list, verify or restore the catalog at revision n
  --from-snapshot <n>        start at the snapshot of revision n when an earlier one is lost
  --checkpoint <path>        a saved head checkpoint
  --include-system           include the reserved system area
restore options:
  --output <dir> --path </a/b> --version <revision> --current-only --include-trash
  --collision skip|keep-both|overwrite --windows-names --salvage --ignore-space
verify options:
  --path </a/b> --full
`

func main() {
	os.Exit(run(os.Args[1:], os.Stdout, os.Stderr))
}

func run(args []string, stdout, stderr io.Writer) int {
	if len(args) == 0 || args[0] == "-h" || args[0] == "--help" || args[0] == "help" {
		fmt.Fprint(stderr, usage)
		if len(args) == 0 {
			return int(reader.Usage)
		}
		return 0
	}
	cmd := args[0]
	fs := flag.NewFlagSet(cmd, flag.ContinueOnError)
	fs.SetOutput(stderr)
	fs.Usage = func() { fmt.Fprint(stderr, usage) }
	var c reader.Common
	var sources multi
	var revision, fromSnapshot string
	fs.StringVar(&c.KeyFile, "key-file", "", "")
	fs.StringVar(&c.PassphraseFile, "passphrase-file", "", "")
	fs.Var(&sources, "source", "")
	fs.StringVar(&c.Branch, "branch", "", "")
	fs.StringVar(&revision, "revision", "", "")
	fs.StringVar(&fromSnapshot, "from-snapshot", "", "")
	fs.StringVar(&c.Checkpoint, "checkpoint", "", "")
	fs.BoolVar(&c.IncludeSystem, "include-system", false, "")
	var opt reader.RestoreOptions
	var path, version string
	var full bool
	switch cmd {
	case "restore":
		fs.StringVar(&opt.Output, "output", "", "")
		fs.StringVar(&opt.Path, "path", "", "")
		fs.StringVar(&version, "version", "", "")
		fs.BoolVar(&opt.CurrentOnly, "current-only", false, "")
		fs.BoolVar(&opt.IncludeTrash, "include-trash", false, "")
		fs.StringVar(&opt.Collision, "collision", "skip", "")
		fs.BoolVar(&opt.WindowsNames, "windows-names", false, "")
		fs.BoolVar(&opt.Salvage, "salvage", false, "")
		fs.BoolVar(&opt.IgnoreSpace, "ignore-space", false, "")
	case "verify":
		fs.StringVar(&path, "path", "", "")
		fs.BoolVar(&full, "full", false, "")
	case "export-catalog":
		fs.StringVar(&opt.Output, "output", "", "")
	case "inspect", "list":
	default:
		fmt.Fprintf(stderr, "error: unknown command %q\n%s", cmd, usage)
		return int(reader.Usage)
	}
	if err := fs.Parse(args[1:]); err != nil {
		return int(reader.Usage)
	}
	bad := func(format string, a ...any) int {
		fmt.Fprintf(stderr, "error: "+format+"\n", a...)
		return int(reader.Usage)
	}
	if fs.NArg() > 0 {
		return bad("unexpected argument %q", fs.Arg(0))
	}
	if c.KeyFile == "" {
		return bad("--key-file is required")
	}
	if len(sources) == 0 {
		return bad("at least one --source is required")
	}
	c.Sources = sources
	if revision != "" {
		n, err := strconv.ParseUint(revision, 10, 64)
		if err != nil || n == 0 {
			return bad("--revision needs a revision number of 1 or more")
		}
		c.Revision = n
	}
	if version != "" {
		n, err := strconv.ParseUint(version, 10, 64)
		if err != nil || n == 0 {
			return bad("--version needs the number of the revision that committed the version")
		}
		opt.Version = n
	}
	if fromSnapshot != "" {
		n, err := strconv.ParseUint(fromSnapshot, 10, 64)
		if err != nil || n == 0 {
			return bad("--from-snapshot needs a revision number of 1 or more")
		}
		c.FromSnapshot = n
	}
	switch cmd {
	case "inspect":
		return int(reader.Inspect(c, stdout))
	case "list":
		return int(reader.List(c, stdout))
	case "verify":
		return int(reader.Verify(c, path, full, stdout))
	case "restore":
		if opt.Output == "" {
			return bad("restore needs --output")
		}
		switch opt.Collision {
		case "skip", "keep-both", "overwrite":
		default:
			return bad("--collision is skip, keep-both or overwrite")
		}
		return int(reader.RestoreCmd(c, opt, stdout))
	case "export-catalog":
		if opt.Output == "" {
			return bad("export-catalog needs --output <file>")
		}
		return int(reader.ExportCatalog(c, opt.Output, stdout))
	}
	return int(reader.Usage)
}
