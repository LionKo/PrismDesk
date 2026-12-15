package main

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http/httptest"
	"net/netip"
	"path/filepath"
	"testing"
	"time"

	"github.com/tailscale/go-winio"
	"tailscale.com/control/controlclient"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnlocal"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/ipn/store"
	"tailscale.com/tsd"
	"tailscale.com/tstest/integration"
	"tailscale.com/tstest/integration/testcontrol"
	"tailscale.com/types/logid"
	"tailscale.com/wgengine"
	"tailscale.com/wgengine/router"
)

func ipcCallPipe(t *testing.T, pipePath, method string, params any) IpcResponse {
	t.Helper()
	timeout := 5 * time.Second
	conn, err := winio.DialPipe(pipePath, &timeout)
	if err != nil {
		t.Fatalf("DialPipe(%s): %v", pipePath, err)
	}
	defer conn.Close()

	var rawParams json.RawMessage
	if params != nil {
		b, err := json.Marshal(params)
		if err != nil {
			t.Fatalf("marshal params: %v", err)
		}
		rawParams = b
	}
	reqBytes, err := json.Marshal(IpcRequest{Method: method, Params: rawParams})
	if err != nil {
		t.Fatalf("marshal req: %v", err)
	}
	reqBytes = append(reqBytes, '\n')
	if _, err := conn.Write(reqBytes); err != nil {
		t.Fatalf("write req: %v", err)
	}
	line, err := bufio.NewReader(conn).ReadBytes('\n')
	if err != nil {
		t.Fatalf("read resp: %v", err)
	}
	var resp IpcResponse
	if err := json.Unmarshal(line, &resp); err != nil {
		t.Fatalf("unmarshal resp %q: %v", string(line), err)
	}
	return resp
}

func TestAutostartRequiresWorkingTunBeforeServingIPC(t *testing.T) {
	failure := fmt.Errorf("test adapter unavailable")
	start := func() error { return failure }
	if err := autostartEngine(true, start); err != failure {
		t.Fatalf("TUN failure must reach supervisor, got %v", err)
	}
	if err := autostartEngine(false, start); err != nil {
		t.Fatalf("userspace login should remain available: %v", err)
	}
	if err := autostartEngine(true, func() error { return nil }); err != nil {
		t.Fatal(err)
	}
}

func TestNetDaemonNamedPipeTunnelAndWhoIsLocalPort(t *testing.T) {
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()

	quietLogf := func(string, ...any) {}
	derpMap := integration.RunDERPAndSTUN(t, quietLogf, "127.0.0.1")
	control := &testcontrol.Server{
		DERPMap:          derpMap,
		Logf:             quietLogf,
		AllNodesSameUser: true,
	}
	controlHTTP := httptest.NewServer(control)
	defer controlHTTP.Close()

	// Mock local core-host HTTP listener on an ephemeral port
	mockHostLn, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("mock host listen: %v", err)
	}
	defer mockHostLn.Close()
	mockHostPort := mockHostLn.Addr().(*net.TCPAddr).Port

	// Spin up Host NetDaemon + Named Pipe
	hostPipe := fmt.Sprintf(`\\.\pipe\PrismDeskNetIPCTestHost-%d`, time.Now().UnixNano())
	hostDaemon := NewNetDaemon(t.TempDir(), "prismdesk-host-ipc", false, cancel)
	defer hostDaemon.Close()
	hostLn, err := listenControlPipe(hostPipe)
	if err != nil {
		t.Fatalf("listen host pipe: %v", err)
	}
	go func() { _ = ServeIpcListener(ctx, hostLn, hostDaemon) }()

	// Spin up Client NetDaemon + Named Pipe
	clientPipe := fmt.Sprintf(`\\.\pipe\PrismDeskNetIPCTestClient-%d`, time.Now().UnixNano())
	clientDaemon := NewNetDaemon(t.TempDir(), "prismdesk-client-ipc", false, cancel)
	defer clientDaemon.Close()
	clientLn, err := listenControlPipe(clientPipe)
	if err != nil {
		t.Fatalf("listen client pipe: %v", err)
	}
	go func() { _ = ServeIpcListener(ctx, clientLn, clientDaemon) }()

	// 1) Ping both daemons over ACL-protected Named Pipes
	if resp := ipcCallPipe(t, hostPipe, "ping", nil); !resp.Ok {
		t.Fatalf("host ping failed: %+v", resp)
	}
	if resp := ipcCallPipe(t, clientPipe, "ping", nil); !resp.Ok {
		t.Fatalf("client ping failed: %+v", resp)
	}

	// 2) Start login on both against local testcontrol
	loginParams := StartLoginParams{
		ControlURL:  controlHTTP.URL,
		OpenBrowser: false,
	}
	if resp := ipcCallPipe(t, hostPipe, "start_login", loginParams); !resp.Ok {
		t.Fatalf("host start_login failed: %+v", resp)
	}
	if resp := ipcCallPipe(t, clientPipe, "start_login", loginParams); !resp.Ok {
		t.Fatalf("client start_login failed: %+v", resp)
	}

	// Wait for both nodes to report Running & IPv4
	var hostIP string
	for i := 0; i < 40; i++ {
		resp := ipcCallPipe(t, hostPipe, "get_status", nil)
		b, _ := json.Marshal(resp.Data)
		var st DaemonStatus
		_ = json.Unmarshal(b, &st)
		if st.LoggedIn && st.SelfNode != nil && st.SelfNode.TailscaleIP != "" {
			hostIP = st.SelfNode.TailscaleIP
			break
		}
		time.Sleep(250 * time.Millisecond)
	}
	if hostIP == "" {
		t.Fatalf("host node did not come online")
	}

	for i := 0; i < 40; i++ {
		resp := ipcCallPipe(t, clientPipe, "get_status", nil)
		b, _ := json.Marshal(resp.Data)
		var st DaemonStatus
		_ = json.Unmarshal(b, &st)
		if st.LoggedIn && st.SelfNode != nil && st.SelfNode.TailscaleIP != "" {
			break
		}
		time.Sleep(250 * time.Millisecond)
	}

	// The streaming route monitor requests a single sample over this IPC.
	probe := ipcCallPipe(t, clientPipe, "ping_peer", map[string]any{"target": hostIP, "single": true})
	if !probe.Ok {
		t.Fatalf("single probe IPC error: %+v", probe)
	}
	var pong PingPeerResponse
	data, _ := json.Marshal(probe.Data)
	if err := json.Unmarshal(data, &pong); err != nil || pong.HostIP != hostIP {
		t.Fatalf("single probe response mismatch: %+v", probe)
	}

	// 3) Activate host inbound relay pointing HTTP 47989 -> mockHostPort
	relayResp := ipcCallPipe(t, hostPipe, "set_host_relay", HostRelayConfig{
		Enabled:     true,
		TargetHost:  "127.0.0.1",
		HTTPPort:    mockHostPort,
		HTTPSPort:   mockHostPort,
		RTSPPort:    mockHostPort,
		VideoPort:   47998,
		ControlPort: 47999,
		AudioPort:   48000,
	})
	if !relayResp.Ok {
		t.Fatalf("set_host_relay failed: %+v", relayResp)
	}

	// 4) Open client loopback tunnel to hostIP
	tunResp := ipcCallPipe(t, clientPipe, "open_tunnel", map[string]string{"peer_ip": hostIP})
	if !tunResp.Ok {
		t.Fatalf("open_tunnel failed: %+v", tunResp)
	}
	tb, _ := json.Marshal(tunResp.Data)
	var tun TunnelInfo
	_ = json.Unmarshal(tb, &tun)
	if tun.LocalBindIP == "" {
		t.Fatalf("empty tunnel LocalBindIP: %+v", tun)
	}
	t.Logf("[IPC E2E] Client tunnel allocated: %s:47989 -> %s:47989", tun.LocalBindIP, hostIP)

	// 5) Mock core-host accepts connection on 127.0.0.1 and calls whois_local_port over host Named Pipe!
	verifiedCh := make(chan WhoIsVerifiedResponse, 1)
	go func() {
		conn, aerr := mockHostLn.Accept()
		if aerr != nil {
			return
		}
		defer conn.Close()
		srcPort := conn.RemoteAddr().(*net.TCPAddr).Port
		wResp := ipcCallPipe(t, hostPipe, "whois_local_port", map[string]int{"local_port": srcPort})
		wb, _ := json.Marshal(wResp.Data)
		var verified WhoIsVerifiedResponse
		_ = json.Unmarshal(wb, &verified)
		verifiedCh <- verified
		_, _ = io.Copy(conn, conn)
	}()

	c, err := net.DialTimeout("tcp4", fmt.Sprintf("%s:%d", tun.LocalBindIP, tun.HTTPPort), 5*time.Second)
	if err != nil {
		t.Fatalf("dial client tunnel %s:%d: %v", tun.LocalBindIP, tun.HTTPPort, err)
	}
	defer c.Close()

	payload := []byte("GET /autopair HTTP/1.1\r\n\r\n")
	if _, err := c.Write(payload); err != nil {
		t.Fatalf("write payload: %v", err)
	}
	got := make([]byte, len(payload))
	if _, err := io.ReadFull(c, got); err != nil {
		t.Fatalf("read payload: %v", err)
	}
	if !bytes.Equal(payload, got) {
		t.Fatalf("echo mismatch")
	}

	verified := <-verifiedCh
	if !verified.Verified {
		t.Fatalf("expected whois_local_port verified=true, got: %+v", verified)
	}
	t.Logf("[IPC E2E] Authentic WhoIsLocalPort verified: host=%s ip=%s uid=%d", verified.Hostname, verified.IP, verified.UserID)

	// 6) Verify an unforwarded local port is strictly rejected!
	fakeResp := ipcCallPipe(t, hostPipe, "whois_local_port", map[string]int{"local_port": 1})
	fb, _ := json.Marshal(fakeResp.Data)
	var fakeWho WhoIsVerifiedResponse
	_ = json.Unmarshal(fb, &fakeWho)
	if fakeWho.Verified {
		t.Fatalf("expected spoofed/unknown local port to be rejected, got: %+v", fakeWho)
	}

	// 7) Verify HTTP <HttpsPort> and RTSP server_port= rewrite helpers
	rewrittenXML := string(rewriteServerInfoHTTPSPort(5129)([]byte("<root><HttpsPort>47984</HttpsPort></root>")))
	if rewrittenXML != "<root><HttpsPort>5129</HttpsPort></root>" {
		t.Fatalf("unexpected HttpsPort rewrite: %s", rewrittenXML)
	}
	rewrittenRTSP := string(rewriteRTSPServerPorts(56631, 56632, 56633)([]byte("Transport: unicast;server_port=47998\r\nTransport: unicast;server_port=47999\r\nTransport: unicast;server_port=48000\r\n")))
	if rewrittenRTSP != "Transport: unicast;server_port=56631\r\nTransport: unicast;server_port=56632\r\nTransport: unicast;server_port=56633\r\n" {
		t.Fatalf("unexpected RTSP rewrite: %s", rewrittenRTSP)
	}

	// 8) Close tunnel cleanly
	closeResp := ipcCallPipe(t, clientPipe, "close_tunnel", map[string]string{"peer_ip": hostIP})
	if !closeResp.Ok {
		t.Fatalf("close_tunnel failed: %+v", closeResp)
	}
}

func TestOSRouterHookRegistered(t *testing.T) {
	if !router.HookNewUserspaceRouter.IsSet() {
		t.Fatalf("router.HookNewUserspaceRouter is not registered; blank import _ \"tailscale.com/wgengine/router/osrouter\" is required for Wintun OS-level TUN mode")
	}
}

func startTestWintunLocalBackend(
	t *testing.T,
	stateDir string,
	controlURL string,
	hostname string,
	loginFlags controlclient.LoginFlags,
	prefs *ipn.Prefs,
) (*ipnlocal.LocalBackend, func()) {
	t.Helper()
	quietLogf := func(string, ...any) {}

	sys := tsd.NewSystem()
	eng, err := wgengine.NewFakeUserspaceEngine(
		quietLogf,
		sys.Set,
		sys.ControlKnobs(),
		sys.HealthTracker.Get(),
		sys.UserMetricsRegistry(),
		sys.Bus.Get(),
	)
	if err != nil {
		sys.Bus.Get().Close()
		t.Fatalf("NewFakeUserspaceEngine: %v", err)
	}
	sys.Set(eng)
	sys.HealthTracker.Get().SetMetricsRegistry(sys.UserMetricsRegistry())

	statePath := filepath.Join(stateDir, "tailscaled.state")
	st, err := store.New(quietLogf, statePath)
	if err != nil {
		eng.Close()
		sys.Bus.Get().Close()
		t.Fatalf("store.New(%s): %v", statePath, err)
	}
	sys.Set(st)

	if w, ok := sys.Tun.GetOK(); ok {
		w.Start()
	}

	var logID logid.PublicID
	lb, err := ipnlocal.NewLocalBackend(quietLogf, logID, sys, loginFlags)
	if err != nil {
		eng.Close()
		sys.Bus.Get().Close()
		t.Fatalf("NewLocalBackend: %v", err)
	}
	lb.SetVarRoot(stateDir)

	if prefs == nil {
		prefs = buildWintunInitialPrefs(WintunEngineConfig{
			Hostname:   hostname,
			StateDir:   stateDir,
			ControlURL: controlURL,
		})
	}
	if err := lb.Start(ipn.Options{UpdatePrefs: prefs}); err != nil {
		lb.Shutdown()
		eng.Close()
		sys.Bus.Get().Close()
		t.Fatalf("lb.Start: %v", err)
	}

	cleanup := func() {
		lb.Shutdown()
		eng.Close()
		sys.Bus.Get().Close()
	}
	return lb, cleanup
}

func waitLocalBackendRunning(t *testing.T, lb *ipnlocal.LocalBackend, timeout time.Duration) (string, string) {
	t.Helper()
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		st := lb.Status()
		if st != nil && st.BackendState == "Running" && st.Self != nil && len(st.Self.TailscaleIPs) > 0 {
			return string(st.Self.ID), preferredIP(st.Self.TailscaleIPs)
		}
		time.Sleep(100 * time.Millisecond)
	}
	st := lb.Status()
	state := "<nil>"
	if st != nil {
		state = st.BackendState
	}
	t.Fatalf("LocalBackend did not reach Running within %v (state=%s)", timeout, state)
	return "", ""
}

func TestWintunLocalBackendWindowsRestartPreservesLoginState(t *testing.T) {
	// Verify our Wintun engine uses LocalBackendStartKeyOSNeutral + ForceDaemon=true
	if wintunLocalBackendLoginFlags()&controlclient.LocalBackendStartKeyOSNeutral == 0 {
		t.Fatalf("wintunLocalBackendLoginFlags must include LocalBackendStartKeyOSNeutral")
	}

	quietLogf := func(string, ...any) {}
	derpMap := integration.RunDERPAndSTUN(t, quietLogf, "127.0.0.1")
	control := &testcontrol.Server{
		DERPMap:          derpMap,
		Logf:             quietLogf,
		AllNodesSameUser: true,
	}
	controlHTTP := httptest.NewServer(control)
	defer controlHTTP.Close()

	stateDir := t.TempDir()

	// 1. First boot & interactive login (simulates initial login before version update)
	lb1, close1 := startTestWintunLocalBackend(
		t,
		stateDir,
		controlHTTP.URL,
		"prismdesk-wintun-persist",
		wintunLocalBackendLoginFlags(),
		nil,
	)
	if err := lb1.StartLoginInteractive(context.Background()); err != nil {
		close1()
		t.Fatalf("StartLoginInteractive: %v", err)
	}
	nodeID1, ip1 := waitLocalBackendRunning(t, lb1, 20*time.Second)
	t.Logf("[Persist] Initial login online: nodeID=%s ip=%s", nodeID1, ip1)

	// 2. Full shutdown (simulates PrismDeskService stop + binary upgrade)
	close1()

	// 3. Cold restart on the exact same stateDir with ZERO StartLoginInteractive call
	lb2, close2 := startTestWintunLocalBackend(
		t,
		stateDir,
		controlHTTP.URL,
		"prismdesk-wintun-persist",
		wintunLocalBackendLoginFlags(),
		nil,
	)
	defer close2()

	nodeID2, ip2 := waitLocalBackendRunning(t, lb2, 20*time.Second)
	if nodeID2 != nodeID1 || ip2 != ip1 {
		t.Fatalf("expected persisted identity after restart (%s / %s), got (%s / %s)", nodeID1, ip1, nodeID2, ip2)
	}
	st2 := lb2.Status()
	if st2.BackendState == "NeedsLogin" || st2.AuthURL != "" {
		t.Fatalf("restarted Wintun backend unexpectedly requested login: state=%s authURL=%q", st2.BackendState, st2.AuthURL)
	}
	t.Logf("[Persist] Cold restart preserved identity: nodeID=%s ip=%s", nodeID2, ip2)
}

func TestWintunLegacyV018StateRecoveryOnUpgrade(t *testing.T) {
	// Simulates a user who logged in on v0.1.8 (where tun_engine.go omitted
	// LocalBackendStartKeyOSNeutral and left ForceDaemon=false, writing _current-profile
	// while clearing server-mode-start-key) and then upgrades to the fixed build.
	quietLogf := func(string, ...any) {}
	derpMap := integration.RunDERPAndSTUN(t, quietLogf, "127.0.0.1")
	control := &testcontrol.Server{
		DERPMap:          derpMap,
		Logf:             quietLogf,
		AllNodesSameUser: true,
	}
	controlHTTP := httptest.NewServer(control)
	defer controlHTTP.Close()

	stateDir := t.TempDir()

	legacyPrefs := ipn.NewPrefs()
	legacyPrefs.Hostname = "prismdesk-v018-upgrade"
	legacyPrefs.WantRunning = true
	legacyPrefs.ForceDaemon = false
	legacyPrefs.ControlURL = controlHTTP.URL
	legacyPrefs.CorpDNS = true
	legacyPrefs.RouteAll = true

	// 1. Seed state file using legacy v0.1.8 flags (LoginDefault without OS-neutral flag)
	lbLegacy, closeLegacy := startTestWintunLocalBackend(
		t,
		stateDir,
		controlHTTP.URL,
		"prismdesk-v018-upgrade",
		controlclient.LoginDefault,
		legacyPrefs,
	)
	if err := lbLegacy.StartLoginInteractive(context.Background()); err != nil {
		closeLegacy()
		t.Fatalf("legacy StartLoginInteractive: %v", err)
	}
	nodeID1, ip1 := waitLocalBackendRunning(t, lbLegacy, 20*time.Second)
	closeLegacy()

	// 2. Upgrade to fixed build: must recover existing v0.1.8 login automatically without re-auth!
	lbFixed, closeFixed := startTestWintunLocalBackend(
		t,
		stateDir,
		controlHTTP.URL,
		"prismdesk-v018-upgrade",
		wintunLocalBackendLoginFlags(),
		nil,
	)
	defer closeFixed()

	nodeID2, ip2 := waitLocalBackendRunning(t, lbFixed, 20*time.Second)
	if nodeID2 != nodeID1 || ip2 != ip1 {
		t.Fatalf("upgrade from v0.1.8 failed to preserve node identity: want (%s / %s), got (%s / %s)", nodeID1, ip1, nodeID2, ip2)
	}
	t.Logf("[Upgrade Recovery] Seamlessly recovered v0.1.8 state: nodeID=%s ip=%s", nodeID2, ip2)
}

func TestTsnetUserspaceRestartPreservesLoginState(t *testing.T) {
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()

	quietLogf := func(string, ...any) {}
	derpMap := integration.RunDERPAndSTUN(t, quietLogf, "127.0.0.1")
	control := &testcontrol.Server{
		DERPMap:          derpMap,
		Logf:             quietLogf,
		AllNodesSameUser: true,
	}
	controlHTTP := httptest.NewServer(control)
	defer controlHTTP.Close()

	stateDir := t.TempDir()

	// 1. First NetDaemon instance logs in
	pipe1 := fmt.Sprintf(`\\.\pipe\PrismDeskNetPersist1-%d`, time.Now().UnixNano())
	d1 := NewNetDaemon(stateDir, "prismdesk-tsnet-persist", false, cancel)
	ln1, err := listenControlPipe(pipe1)
	if err != nil {
		t.Fatalf("listen pipe1: %v", err)
	}
	ctx1, cancel1 := context.WithCancel(ctx)
	go func() { _ = ServeIpcListener(ctx1, ln1, d1) }()

	if resp := ipcCallPipe(t, pipe1, "start_login", StartLoginParams{
		ControlURL:  controlHTTP.URL,
		OpenBrowser: false,
	}); !resp.Ok {
		cancel1()
		d1.Close()
		t.Fatalf("start_login failed: %+v", resp)
	}

	var ip1 string
	for i := 0; i < 60; i++ {
		resp := ipcCallPipe(t, pipe1, "get_status", nil)
		b, _ := json.Marshal(resp.Data)
		var st DaemonStatus
		_ = json.Unmarshal(b, &st)
		if st.LoggedIn && st.SelfNode != nil && st.SelfNode.TailscaleIP != "" {
			ip1 = st.SelfNode.TailscaleIP
			break
		}
		time.Sleep(250 * time.Millisecond)
	}
	if ip1 == "" {
		cancel1()
		d1.Close()
		t.Fatalf("initial tsnet daemon did not reach LoggedIn")
	}

	// Shut down first instance cleanly (simulates upgrade & restart)
	cancel1()
	_ = ln1.Close()
	d1.Close()

	// 2. Cold restart new NetDaemon on the same stateDir with autostart (EnsureStarted, NO start_login)
	pipe2 := fmt.Sprintf(`\\.\pipe\PrismDeskNetPersist2-%d`, time.Now().UnixNano())
	d2 := NewNetDaemon(stateDir, "prismdesk-tsnet-persist", false, cancel)
	defer d2.Close()
	if err := d2.EnsureStarted(controlHTTP.URL, "", "prismdesk-tsnet-persist"); err != nil {
		t.Fatalf("d2.EnsureStarted: %v", err)
	}
	ln2, err := listenControlPipe(pipe2)
	if err != nil {
		t.Fatalf("listen pipe2: %v", err)
	}
	ctx2, cancel2 := context.WithCancel(ctx)
	defer cancel2()
	go func() { _ = ServeIpcListener(ctx2, ln2, d2) }()

	var ip2 string
	for i := 0; i < 60; i++ {
		resp := ipcCallPipe(t, pipe2, "get_status", nil)
		b, _ := json.Marshal(resp.Data)
		var st DaemonStatus
		_ = json.Unmarshal(b, &st)
		if st.NeedsLogin {
			t.Fatalf("restarted tsnet daemon unexpectedly entered NeedsLogin: %+v", st)
		}
		if st.LoggedIn && st.SelfNode != nil && st.SelfNode.TailscaleIP != "" {
			ip2 = st.SelfNode.TailscaleIP
			break
		}
		time.Sleep(250 * time.Millisecond)
	}
	if ip2 != ip1 {
		t.Fatalf("expected tsnet IP %s after restart, got %s", ip1, ip2)
	}
	t.Logf("[tsnet Persist] Restart preserved Tailscale IP: %s", ip2)
}

func TestPeerRelayPingClassification(t *testing.T) {
	const relay = "192.0.2.1:40000:vni:2"
	res := pingResultFromTailcfg(netip.MustParseAddr("100.64.0.2"), &ipnstate.PingResult{
		PeerRelay: relay, LatencySeconds: 0.017,
	})
	if !res.Reachable || res.ConnectionType != "peer_relay" || res.Relay == nil || *res.Relay != relay {
		t.Fatalf("expected a reachable peer relay, got %+v", res)
	}
}

func TestRunMultiProbeDiscoPingShortCircuitsOnDirect(t *testing.T) {
	peerIP := netip.MustParseAddr("100.98.34.107")

	// Case 1: Cold peer starts on DERP (2353ms), second probe punches through to Direct (4.17ms)
	calls := 0
	res := runMultiProbeDiscoPing(
		context.Background(),
		peerIP,
		3,
		2*time.Second,
		5*time.Millisecond,
		func(_ context.Context, _ netip.Addr) (*ipnstate.PingResult, error) {
			calls++
			if calls == 1 {
				return &ipnstate.PingResult{DERPRegionCode: "sfo", LatencySeconds: 2.35319}, nil
			}
			return &ipnstate.PingResult{Endpoint: "14.145.65.25:4489", LatencySeconds: 0.00417}, nil
		},
	)
	if calls != 2 {
		t.Fatalf("expected short-circuit after 2 probes on direct upgrade, got %d", calls)
	}
	if !res.Reachable || res.ConnectionType != "direct" || res.TailscaleRTTMs == nil || *res.TailscaleRTTMs > 5.0 {
		t.Fatalf("expected direct 4.17ms result, got %+v", res)
	}

	// Case 2: Already direct on probe 1 -> stops immediately after 1 probe
	calls = 0
	res2 := runMultiProbeDiscoPing(
		context.Background(),
		peerIP,
		3,
		2*time.Second,
		5*time.Millisecond,
		func(_ context.Context, _ netip.Addr) (*ipnstate.PingResult, error) {
			calls++
			return &ipnstate.PingResult{Endpoint: "14.145.65.25:4489", LatencySeconds: 0.0035}, nil
		},
	)
	if calls != 1 || res2.ConnectionType != "direct" {
		t.Fatalf("expected immediate 1-probe direct return, calls=%d res=%+v", calls, res2)
	}

	// Case 3: All 3 probes remain DERP -> returns lowest-RTT DERP result
	calls = 0
	latencies := []float64{2.35, 0.45, 0.62}
	res3 := runMultiProbeDiscoPing(
		context.Background(),
		peerIP,
		3,
		2*time.Second,
		5*time.Millisecond,
		func(_ context.Context, _ netip.Addr) (*ipnstate.PingResult, error) {
			lat := latencies[calls]
			calls++
			return &ipnstate.PingResult{DERPRegionCode: "sfo", LatencySeconds: lat}, nil
		},
	)
	if calls != 3 || !res3.Reachable || res3.ConnectionType != "derp" || res3.TailscaleRTTMs == nil || *res3.TailscaleRTTMs != 450.0 {
		t.Fatalf("expected best DERP 450ms across 3 probes, calls=%d res=%+v", calls, res3)
	}

	// Case 4: Probe 1 fails with timeout, probe 2 succeeds direct -> recovers cleanly
	calls = 0
	res4 := runMultiProbeDiscoPing(
		context.Background(),
		peerIP,
		3,
		2*time.Second,
		5*time.Millisecond,
		func(_ context.Context, _ netip.Addr) (*ipnstate.PingResult, error) {
			calls++
			if calls == 1 {
				return nil, context.DeadlineExceeded
			}
			return &ipnstate.PingResult{Endpoint: "14.145.65.25:4489", LatencySeconds: 0.005}, nil
		},
	)
	if calls != 2 || !res4.Reachable || res4.ConnectionType != "direct" {
		t.Fatalf("expected direct recovery on probe 2, calls=%d res=%+v", calls, res4)
	}
}

func TestToPeerSnapshotPropagatesActiveFlagForIdleCachedDirectPeers(t *testing.T) {
	idleDirect := &ipnstate.PeerStatus{
		ID:           "peer-idle",
		HostName:     "prismdesk-knight",
		TailscaleIPs: []netip.Addr{netip.MustParseAddr("100.106.7.106")},
		Online:       true,
		Active:       false,
		CurAddr:      "14.145.59.124:36919",
		Relay:        "sin",
	}
	snapIdle := toPeerSnapshot(idleDirect, "fallback", false, 1, false)
	if snapIdle.ConnectionType != "direct" || snapIdle.Active {
		t.Fatalf("expected idle peer with stale CurAddr to report direct + active=false, got %+v", snapIdle)
	}

	hotDirect := *idleDirect
	hotDirect.Active = true
	snapHot := toPeerSnapshot(&hotDirect, "fallback", false, 1, false)
	if snapHot.ConnectionType != "direct" || !snapHot.Active {
		t.Fatalf("expected hot peer to report direct + active=true, got %+v", snapHot)
	}
}

func TestToPeerSnapshotPrefersTailscaleDNSNameOverOSHostname(t *testing.T) {
	renamed := &ipnstate.PeerStatus{
		ID:           "peer-renamed",
		HostName:     "prismdesk-knight",
		DNSName:      "p-knight.tail1234.ts.net.",
		TailscaleIPs: []netip.Addr{netip.MustParseAddr("100.106.7.106")},
		Online:       true,
	}
	if got := toPeerSnapshot(renamed, "fallback", false, 1, false).Hostname; got != "p-knight" {
		t.Fatalf("expected Tailscale console name p-knight, got %q", got)
	}

	sameCaseInsensitive := &ipnstate.PeerStatus{
		ID:           "peer-case",
		HostName:     "Workstation-B",
		DNSName:      "workstation-b.tail1234.ts.net.",
		TailscaleIPs: []netip.Addr{netip.MustParseAddr("100.106.7.107")},
		Online:       true,
	}
	if got := toPeerSnapshot(sameCaseInsensitive, "fallback", false, 1, false).Hostname; got != "Workstation-B" {
		t.Fatalf("expected original HostName casing Workstation-B, got %q", got)
	}

	noDNS := &ipnstate.PeerStatus{
		ID:           "peer-nodns",
		HostName:     "pd-knight",
		DNSName:      "",
		TailscaleIPs: []netip.Addr{netip.MustParseAddr("100.106.7.108")},
		Online:       true,
	}
	if got := toPeerSnapshot(noDNS, "fallback", false, 1, false).Hostname; got != "pd-knight" {
		t.Fatalf("expected fallback to HostName pd-knight, got %q", got)
	}

	onlyIP := &ipnstate.PeerStatus{
		ID:           "peer-ip",
		HostName:     "",
		DNSName:      "",
		TailscaleIPs: []netip.Addr{netip.MustParseAddr("100.106.7.109")},
		Online:       true,
	}
	if got := toPeerSnapshot(onlyIP, "fallback", false, 1, false).Hostname; got != "100.106.7.109" {
		t.Fatalf("expected fallback to Tailscale IP, got %q", got)
	}
}

func TestFormatEmbeddedHostnameUsesShortPdPrefix(t *testing.T) {
	if got := formatEmbeddedHostname("Knight"); got != "pd-knight" {
		t.Fatalf("expected pd-knight, got %q", got)
	}
	if got := formatEmbeddedHostname("  My_PC 01!  "); got != "pd-mypc01" {
		t.Fatalf("expected pd-mypc01, got %q", got)
	}
	if got := formatEmbeddedHostname("!!!"); got != "pd-pc" {
		t.Fatalf("expected pd-pc, got %q", got)
	}
}
