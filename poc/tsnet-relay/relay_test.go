package main

import (
	"bytes"
	"context"
	"io"
	"net"
	"testing"
	"time"
)

func TestTCPRelayBidirectional(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	// Mock backend TCP echo server (simulates core-host nvhttp/rtsp)
	backendLn, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("backend listen: %v", err)
	}
	defer backendLn.Close()

	go func() {
		for {
			c, err := backendLn.Accept()
			if err != nil {
				return
			}
			go func(conn net.Conn) {
				defer conn.Close()
				_, _ = io.Copy(conn, conn)
			}(c)
		}
	}()

	// Frontend relay listener
	relayLn, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("relay listen: %v", err)
	}
	stats := &RelayStats{}
	d := &net.Dialer{Timeout: 2 * time.Second}
	go func() {
		_ = ServeTCPRelay(ctx, "test-tcp", relayLn, backendLn.Addr().String(), d.DialContext, nil, stats)
	}()

	conn, err := net.DialTimeout("tcp", relayLn.Addr().String(), 2*time.Second)
	if err != nil {
		t.Fatalf("dial relay: %v", err)
	}
	defer conn.Close()

	want := []byte("PrismDesk GameStream RTSP/NVHTTP payload test 1234567890")
	if _, err := conn.Write(want); err != nil {
		t.Fatalf("write: %v", err)
	}
	got := make([]byte, len(want))
	if _, err := io.ReadFull(conn, got); err != nil {
		t.Fatalf("readfull: %v", err)
	}
	if !bytes.Equal(want, got) {
		t.Fatalf("echo mismatch: got %q, want %q", got, want)
	}
}

func TestUDPRelayAndRTPBenchmarkOverhead(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	// Start backend UDP echo server (simulates remote host video/control port)
	backendPC, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("backend udp listen: %v", err)
	}
	go func() {
		_ = ServeUDPEchoServer(ctx, backendPC)
	}()

	// Start client->host double-hop loopback relay (simulates client local proxy + host local proxy)
	hostRelayPC, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("host relay listen: %v", err)
	}
	clientRelayPC, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("client relay listen: %v", err)
	}

	d := &net.Dialer{Timeout: 2 * time.Second}
	hostStats := &RelayStats{}
	clientStats := &RelayStats{}
	go func() {
		_ = ServeUDPRelay(ctx, "host-udp", hostRelayPC, backendPC.LocalAddr().String(), d.DialContext, nil, hostStats)
	}()
	go func() {
		_ = ServeUDPRelay(ctx, "client-udp", clientRelayPC, hostRelayPC.LocalAddr().String(), d.DialContext, nil, clientStats)
	}()

	// 1) Direct loopback baseline at 60 Mbps (1024-byte RTP packets)
	directRes, err := RunUDPStreamBench(ctx, BenchConfig{
		TargetAddr:  backendPC.LocalAddr().String(),
		Mbps:        60,
		PacketSize:  1024,
		Duration:    2 * time.Second,
		DrainWindow: 300 * time.Millisecond,
	})
	if err != nil {
		t.Fatalf("direct bench: %v", err)
	}

	// 2) Double-hop relayed UDP at 60 Mbps (1024-byte RTP packets)
	relayRes, err := RunUDPStreamBench(ctx, BenchConfig{
		TargetAddr:  clientRelayPC.LocalAddr().String(),
		Mbps:        60,
		PacketSize:  1024,
		Duration:    2 * time.Second,
		DrainWindow: 300 * time.Millisecond,
	})
	if err != nil {
		t.Fatalf("relay bench: %v", err)
	}

	t.Logf("[DIRECT 60Mbps] %s", directRes)
	t.Logf("[2-HOP  60Mbps] %s", relayRes)

	if directRes.PacketsSent == 0 || directRes.LossPercent > 1.0 {
		t.Fatalf("direct baseline unstable: %s", directRes)
	}
	if relayRes.PacketsSent == 0 || relayRes.LossPercent > 2.0 {
		t.Fatalf("relay loss too high: %s", relayRes)
	}
}
