// Package claudecall embeds the static frontend build.
package claudecall

import (
	"embed"
	"io/fs"
)

//go:embed all:web/out
var webFS embed.FS

// WebFS returns the Next.js static export (web/out).
func WebFS() fs.FS {
	sub, err := fs.Sub(webFS, "web/out")
	if err != nil {
		panic(err)
	}
	return sub
}
