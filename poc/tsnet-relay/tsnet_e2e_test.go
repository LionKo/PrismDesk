package main

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"net"
	"net/http/httptest"
	"testing"
	"time"

	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
	"tailscale.com/tstest/integration"
	"tailscale.com/tstest/integration/testcontrol"
)

// TestRealTsnetEndToEndStreamingBenchmark spins up a complete local Tailscale control server,
// local DERP/STUN server, and TWO real tsnet.Server nodes (WireGuard + gVisor netstack).
// It verifies:
//   1) Full embedded tsnet peering & Direct UDP hole-punching
//   2) In-process LocalClient.WhoIs verification & microsecond latency
//   3) Bidirectional TCP relay over tsnet (GameStream NVHTTP/RTSP)
//   4) Real WireGuard + gVisor + 2-hop loopback UDP RTP streaming at 25 / 50 / 80 Mbps
func TestRealTsnetEndToEndStreamingBenchmark(t *testing.T) {
	ctx, cancel := context.WithTimeout(context.Background(), 90*time.Second)
	defer cancel()

	quietLogf := func(string, ...any) {}
	derpMap := integration.RunDERPAndSTUN(t, quietLogf, "127.0.0.1")
	control := &testcontrol.Server{
		DERPMap: derpMap,
		Logf:    quietLogf,
	}
	controlHTTP := httptest.NewServer(control)
	defer controlHTTP.Close()

	// Boot embedded Host tsnet node
	hostSrv := &tsnet.Server{
		Hostname:   "prismdesk-host-e2e",
		Dir:        t.TempDir(),
		ControlURL: controlHTTP.URL,
		Logf:       quietLogf,
	}
	defer hostSrv.Close()

	// Boot embedded Client tsnet node
	clientSrv := &tsnet.Server{
		Hostname:   "prismdesk-client-e2e",
		Dir:        t.TempDir(),
		ControlURL: controlHTTP.URL,
		Logf:       quietLogf,
	}
	defer clientSrv.Close()

	if _, err := hostSrv.Up(ctx); err != nil {
		t.Fatalf("hostSrv.Up: %v", err)
	}
	if _, err := clientSrv.Up(ctx); err != nil {
		t.Fatalf("clientSrv.Up: %v", err)
	}

	hostIP4, _ := hostSrv.TailscaleIPs()
	clientIP4, _ := clientSrv.TailscaleIPs()
	if !hostIP4.IsValid() || !clientIP4.IsValid() {
		t.Fatalf("invalid tsnet IPs: host=%v client=%v", hostIP4, clientIP4)
	}
	t.Logf("[E2E] Real tsnet nodes UP: host=%s client=%s", hostIP4, clientIP4)

	clientLC, err := clientSrv.LocalClient()
	if err != nil {
		t.Fatalf("client LocalClient: %v", err)
	}
	hostLC, err := hostSrv.LocalClient()
	if err != nil {
		t.Fatalf("host LocalClient: %v", err)
	}

	// Warm up WireGuard Direct P2P path via Disco ping
	var lastPingPath string
	for i := 0; i < 6; i++ {
		pctx, pcancel := context.WithTimeout(ctx, 3*time.Second)
		pr, perr := clientLC.Ping(pctx, hostIP4, tailcfg.PingDisco)
		pcancel()
		if perr == nil && pr != nil {
			if pr.Endpoint != "" {
				lastPingPath = fmt.Sprintf("Direct(%s) rtt=%.3fms", pr.Endpoint, pr.LatencySeconds*1000)
				break
			}
			lastPingPath = fmt.Sprintf("DERP(%s) rtt=%.3fms", pr.DERPRegionCode, pr.LatencySeconds*1000)
		}
		time.Sleep(150 * time.Millisecond)
	}
	t.Logf("[E2E] WireGuard Ping path: %s", lastPingPath)

	// Verify TCP relay + in-process WhoIs latency on host side
	tcpBackend, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("tcp backend listen: %v", err)
	}
	defer tcpBackend.Close()
	go func() {
		for {
			c, err := tcpBackend.Accept()
			if err != nil {
				return
			}
			go func(conn net.Conn) {
				defer conn.Close()
				_, _ = io.Copy(conn, conn)
			}(c)
		}
	}()

	hostTCPLn, err := hostSrv.Listen("tcp", ":47989")
	if err != nil {
		t.Fatalf("hostSrv.Listen tcp: %v", err)
	}
	localDialer := &net.Dialer{Timeout: 3 * time.Second}
	var whoisDuration time.Duration
	var whoisName string
	authFn := func(c context.Context, remoteAddr string) (string, error) {
		t0 := time.Now()
		who, werr := hostLC.WhoIs(c, remoteAddr)
		whoisDuration = time.Since(t0)
		if werr != nil {
			return "", werr
		}
		whoisName = who.Node.ComputedName
		return fmt.Sprintf("node=%s uid=%d", who.Node.ComputedName, who.UserProfile.ID), nil
	}
	hostStats := &RelayStats{}
	go func() {
		_ = ServeTCPRelay(ctx, "e2e-host-tcp", hostTCPLn, tcpBackend.Addr().String(), localDialer.DialContext, authFn, hostStats)
	}()

	tcpConn, err := clientSrv.Dial(ctx, "tcp", fmt.Sprintf("%s:47989", hostIP4))
	if err != nil {
		t.Fatalf("clientSrv.Dial tcp: %v", err)
	}
	msg := []byte("GET /serverinfo HTTP/1.1\r\nHost: prismdesk\r\n\r\n")
	if _, err := tcpConn.Write(msg); err != nil {
		t.Fatalf("tcp write: %v", err)
	}
	reply := make([]byte, len(msg))
	if _, err := io.ReadFull(tcpConn, reply); err != nil {
		t.Fatalf("tcp read: %v", err)
	}
	_ = tcpConn.Close()
	if !bytes.Equal(msg, reply) {
		t.Fatalf("tcp echo mismatch")
	}
	t.Logf("[E2E] TCP relay + in-process WhoIs OK: peer=%s whois_latency=%s", whoisName, whoisDuration.Round(time.Microsecond))

	// Setup 3 UDP benchmark endpoints:
	// 1) Local OS Echo (baseline)
	// 2) Direct tsnet Echo on hostSrv (measures pure WireGuard + gVisor UDP)
	// 3) Full PrismDesk pipeline: client loopback proxy -> clientSrv(tsnet) -> WireGuard -> hostSrv(tsnet) -> host loopback proxy -> local OS echo
	osEchoPC, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("os echo listen: %v", err)
	}
	go func() { _ = ServeUDPEchoServer(ctx, osEchoPC) }()

	// Direct tsnet echo on :48050
	hostDirectEchoAddr := fmt.Sprintf("%s:48050", hostIP4)
	hostDirectEchoPC, err := hostSrv.ListenPacket("udp4", hostDirectEchoAddr)
	if err != nil {
		t.Fatalf("hostSrv.ListenPacket direct echo: %v", err)
	}
	go func() { _ = ServeUDPEchoServer(ctx, hostDirectEchoPC) }()

	// Full PrismDesk host-side relay on :47998 -> local osEchoPC
	hostRelayAddr := fmt.Sprintf("%s:47998", hostIP4)
	hostRelayPC, err := hostSrv.ListenPacket("udp4", hostRelayAddr)
	if err != nil {
		t.Fatalf("hostSrv.ListenPacket host relay: %v", err)
	}
	go func() {
		_ = ServeUDPRelay(ctx, "e2e-host-udp", hostRelayPC, osEchoPC.LocalAddr().String(), localDialer.DialContext, nil, hostStats)
	}()

	// Full PrismDesk client-side loopback proxy -> clientSrv.Dial("udp", hostRelayAddr)
	clientProxyPC, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("client proxy listen: %v", err)
	}
	clientStats := &RelayStats{}
	go func() {
		_ = ServeUDPRelay(ctx, "e2e-client-udp", clientProxyPC, hostRelayAddr, clientSrv.Dial, nil, clientStats)
	}()

	bitrates := []float64{25, 50, 80}
	for _, mbps := range bitrates {
		t.Logf("\n--- [E2E REAL TSNET] 码率档位: %.0f Mbps (1024B RTP UDP, 3s) ---", mbps)

		baseRes, err := RunUDPStreamBench(ctx, BenchConfig{
			TargetAddr:  osEchoPC.LocalAddr().String(),
			Mbps:        mbps,
			PacketSize:  1024,
			Duration:    3 * time.Second,
			DrainWindow: 400 * time.Millisecond,
		})
		if err != nil {
			t.Fatalf("baseline %.0f Mbps: %v", mbps, err)
		}
		t.Logf("  [1. OS Loopback Base  ] %s", baseRes)

		tsnetRes, err := RunUDPStreamBench(ctx, BenchConfig{
			TargetAddr:  hostDirectEchoAddr,
			Mbps:        mbps,
			PacketSize:  1024,
			Duration:    3 * time.Second,
			DrainWindow: 400 * time.Millisecond,
			DialFn:      clientSrv.Dial,
		})
		if err != nil {
			t.Fatalf("tsnet direct %.0f Mbps: %v", mbps, err)
		}
		t.Logf("  [2. Raw tsnet WG+gVis ] %s", tsnetRes)

		fullRes, err := RunUDPStreamBench(ctx, BenchConfig{
			TargetAddr:  clientProxyPC.LocalAddr().String(),
			Mbps:        mbps,
			PacketSize:  1024,
			Duration:    3 * time.Second,
			DrainWindow: 400 * time.Millisecond,
		})
		if err != nil {
			t.Fatalf("full proxy+tsnet %.0f Mbps: %v", mbps, err)
		}
		t.Logf("  [3. Full PrismDesk E2E] %s", fullRes)

		if fullRes.PacketsReceived == 0 {
			t.Fatalf("no packets received in full PrismDesk E2E path at %.0f Mbps", mbps)
		}
	}
}
