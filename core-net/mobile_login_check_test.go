//go:build ios

package main

import (
	"testing"
	"time"
)

// Run explicitly with the mobile networking source files, isolated from desktop state.
func TestFreshPhoneSignIn(t *testing.T) {
	dir := t.TempDir()
	n := new(phoneNetwork)
	defer func() {
		if n.server != nil {
			n.server.Close()
		}
	}()
	limit := time.Now().Add(40 * time.Second)
	for time.Now().Before(limit) {
		s, err := n.request("start", dir)
		if err != nil {
			t.Fatal(err)
		}
		if s.AuthURL != "" {
			t.Log("valid login URL received")
			return
		}
		if s.State == "Running" {
			t.Fatal("unexpected existing identity")
		}
		time.Sleep(2 * time.Second)
	}
	t.Fatal("no authorized sign-in origin returned")
}
