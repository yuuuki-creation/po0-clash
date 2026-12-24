//go:build ctstest

package main

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/sagernet/tailscale/ipn"
	"github.com/sagernet/tailscale/ipn/store"
)

func openNodeStore(t *testing.T, dir string) ipn.StateStore {
	t.Helper()
	s, err := store.NewFileStore(t.Logf, filepath.Join(dir, "tailscaled.state"))
	if err != nil {
		t.Fatal(err)
	}
	return s
}

func withStateDirOffline(t *testing.T, dir string, write func()) {
	t.Helper()
	if err := os.Rename(dir, dir+".offline"); err != nil {
		t.Fatal(err)
	}
	write()
	if err := os.Rename(dir+".offline", dir); err != nil {
		t.Fatal(err)
	}
}

func TestFileStoreRetriesAFailedWrite(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "node")
	s := openNodeStore(t, dir)
	const key ipn.StateKey = "test"
	if err := s.WriteState(key, []byte("old")); err != nil {
		t.Fatal(err)
	}
	withStateDirOffline(t, dir, func() {
		if err := s.WriteState(key, []byte("new")); err == nil {
			t.Fatal("write succeeded without the state directory")
		}
	})
	if got, err := s.ReadState(key); err != nil || string(got) != "old" {
		t.Errorf("after the failed write got %q, %v, want old", got, err)
	}
	if err := ipn.WriteState(s, key, []byte("new")); err != nil {
		t.Fatal(err)
	}
	if got, err := openNodeStore(t, dir).ReadState(key); err != nil || string(got) != "new" {
		t.Fatalf("after reopening got %q, %v, want new", got, err)
	}
}
