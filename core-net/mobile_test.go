//go:build ios

package main

import (
	"context"
	"io"
	"net"
	"net/netip"
	"testing"
	"time"

	"tailscale.com/ipn/ipnstate"
	"tailscale.com/types/key"
)

func TestMobileIdentity(t *testing.T) {
	for _, raw := range []string{"http://login.tailscale.com/a", "https://login.tailscale.com.example.org/a", "https://foo@login.tailscale.com/a", "file:///private/test"} {
		if allowedLoginURL(raw) != "" {
			t.Fatal(raw)
		}
	}
	if allowedLoginURL("https://login.tailscale.com/a/123") == "" {
		t.Fatal("login")
	}
	p := &ipnstate.PeerStatus{UserID: 42, HostName: "desktop", Online: true, TailscaleIPs: []netip.Addr{netip.MustParseAddr("100.127.255.254")}}
	s := &ipnstate.Status{BackendState: "Running", Self: &ipnstate.PeerStatus{UserID: 42}, Peer: map[key.NodePublic]*ipnstate.PeerStatus{{}: p}}
	if peers := phonePeers(s); len(peers) != 1 || !peers[0].Owned {
		t.Fatal(peers)
	}
	p.ShareeNode = true
	if phonePeers(s)[0].Owned {
		t.Fatal("shared peer")
	}
	p.ShareeNode = false
	p.UserID = 7
	if phonePeers(s)[0].Owned {
		t.Fatal("other user")
	}
	p.TailscaleIPs = []netip.Addr{netip.MustParseAddr("100.128.0.1")}
	if len(phonePeers(s)) != 0 {
		t.Fatal("outside tailnet")
	}
	if _, err := listenPhone("127.0.0.1", nil); err == nil {
		t.Fatal("invalid relay")
	}
}

func TestMobileForwarders(t *testing.T) {
	// Use unused ports in this test process, even on a Windows host already streaming.
	oldTCP, oldUDP := DefaultTCPPorts, DefaultUDPPorts
	defer func() { DefaultTCPPorts, DefaultUDPPorts = oldTCP, oldUDP }()
	DefaultTCPPorts = []int{0, 0, 0}
	DefaultUDPPorts = []int{0, 0, 0}
	dial := func(ctx context.Context, network, target string) (net.Conn, error) {
		if target != "100.64.0.2:0" {
			t.Errorf("unexpected destination %s", target)
		}
		a, b := net.Pipe()
		go func() { defer b.Close(); _, _ = io.Copy(b, b) }()
		return a, nil
	}
	tun, err := listenPhone("100.64.0.2", dial)
	if err != nil {
		t.Fatal(err)
	}
	defer tun.stop()
	var sockets []net.Conn
	check := func(network, addr string) {
		conn, err := net.DialTimeout(network, addr, time.Second)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { conn.Close() })
		conn.SetDeadline(time.Now().Add(3 * time.Second))
		if _, err = conn.Write([]byte("PrismDesk")); err != nil {
			t.Fatal(err)
		}
		buf := make([]byte, 9)
		if _, err = io.ReadFull(conn, buf); err != nil || string(buf) != "PrismDesk" {
			t.Fatal(network, err)
		}
		if network == "tcp" {
			sockets = append(sockets, conn)
		}
	}
	for _, l := range tun.tcp {
		check("tcp", l.Addr().String())
	}
	for _, u := range tun.udp {
		check("udp", u.LocalAddr().String())
	}
	tun.stop()
	for _, conn := range sockets {
		if _, err = conn.Read(make([]byte, 1)); err == nil {
			t.Fatal("tunnel still open")
		} else if ne, ok := err.(net.Error); ok && ne.Timeout() {
			t.Fatal("stream not closed")
		}
	}
}
