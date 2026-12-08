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
	"testing"
	"time"

	"github.com/tailscale/go-winio"
	"tailscale.com/tstest/integration"
	"tailscale.com/tstest/integration/testcontrol"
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
