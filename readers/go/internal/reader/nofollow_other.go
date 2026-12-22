//go:build !unix

package reader

// noFollow is not available; checkNoLink guards every path instead.
const noFollow = 0
