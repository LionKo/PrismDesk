package main

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"strings"
)

type IpcRequest struct {
	Method string          `json:"method"`
	Params json.RawMessage `json:"params,omitempty"`
}

type IpcResponse struct {
	Ok    bool   `json:"ok"`
	Data  any    `json:"data,omitempty"`
	Error string `json:"error,omitempty"`
}

func ServeIpcListener(ctx context.Context, ln net.Listener, daemon *NetDaemon) error {
	go func() {
		<-ctx.Done()
		_ = ln.Close()
	}()

	for {
		conn, err := ln.Accept()
		if err != nil {
			if ctx.Err() != nil || errors.Is(err, net.ErrClosed) {
				return nil
			}
			continue
		}
		go handleIpcConn(ctx, conn, daemon)
	}
}

func handleIpcConn(ctx context.Context, conn net.Conn, daemon *NetDaemon) {
	defer conn.Close()

	scanner := bufio.NewScanner(conn)
	scanner.Buffer(make([]byte, 4096), 1024*1024)
	enc := json.NewEncoder(conn)

	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if line == "" {
			continue
		}
		var req IpcRequest
		if err := json.Unmarshal([]byte(line), &req); err != nil {
			_ = enc.Encode(IpcResponse{Ok: false, Error: fmt.Sprintf("invalid json: %v", err)})
			continue
		}
		resp := dispatchIpcRequest(ctx, req, daemon)
		if err := enc.Encode(resp); err != nil {
			return
		}
	}
}

func dispatchIpcRequest(ctx context.Context, req IpcRequest, daemon *NetDaemon) IpcResponse {
	switch req.Method {
	case "ping":
		return IpcResponse{Ok: true, Data: map[string]string{"service": "prismdesk-net"}}

	case "get_status":
		return IpcResponse{Ok: true, Data: daemon.GetStatus(ctx)}

	case "start_login":
		var p StartLoginParams
		if len(req.Params) > 0 {
			if err := json.Unmarshal(req.Params, &p); err != nil {
				return IpcResponse{Ok: false, Error: fmt.Sprintf("invalid start_login params: %v", err)}
			}
		}
		res, err := daemon.StartLogin(ctx, p)
		if err != nil {
			return IpcResponse{Ok: false, Error: err.Error()}
		}
		return IpcResponse{Ok: true, Data: res}

	case "logout":
		if err := daemon.Logout(ctx); err != nil {
			return IpcResponse{Ok: false, Error: err.Error()}
		}
		return IpcResponse{Ok: true, Data: map[string]bool{"logged_out": true}}

	case "ping_peer":
		var p struct {
			Target string `json:"target"`
			Single bool   `json:"single"`
		}
		if err := json.Unmarshal(req.Params, &p); err != nil {
			return IpcResponse{Ok: false, Error: fmt.Sprintf("invalid ping_peer params: %v", err)}
		}
		res, err := daemon.probePeer(ctx, p.Target, p.Single)
		if err != nil {
			return IpcResponse{Ok: false, Error: err.Error()}
		}
		return IpcResponse{Ok: true, Data: res}

	case "open_tunnel":
		var p struct {
			PeerIP string `json:"peer_ip"`
		}
		if err := json.Unmarshal(req.Params, &p); err != nil {
			return IpcResponse{Ok: false, Error: fmt.Sprintf("invalid open_tunnel params: %v", err)}
		}
		info, err := daemon.OpenTunnel(p.PeerIP)
		if err != nil {
			return IpcResponse{Ok: false, Error: err.Error()}
		}
		return IpcResponse{Ok: true, Data: info}

	case "close_tunnel":
		var p struct {
			PeerIP string `json:"peer_ip"`
		}
		if err := json.Unmarshal(req.Params, &p); err != nil {
			return IpcResponse{Ok: false, Error: fmt.Sprintf("invalid close_tunnel params: %v", err)}
		}
		closed := daemon.CloseTunnel(p.PeerIP)
		return IpcResponse{Ok: true, Data: map[string]bool{"closed": closed}}

	case "set_host_relay":
		var cfg HostRelayConfig
		if err := json.Unmarshal(req.Params, &cfg); err != nil {
			return IpcResponse{Ok: false, Error: fmt.Sprintf("invalid set_host_relay params: %v", err)}
		}
		if err := daemon.SetHostRelay(cfg); err != nil {
			return IpcResponse{Ok: false, Error: err.Error()}
		}
		return IpcResponse{Ok: true, Data: map[string]bool{"enabled": cfg.Enabled}}

	case "set_tun_mode":
		var p struct {
			Enabled    bool   `json:"enabled"`
			ControlURL string `json:"control_url"`
		}
		if err := json.Unmarshal(req.Params, &p); err != nil {
			return IpcResponse{Ok: false, Error: fmt.Sprintf("invalid set_tun_mode params: %v", err)}
		}
		if err := daemon.SwitchTunMode(p.Enabled, p.ControlURL); err != nil {
			return IpcResponse{Ok: false, Error: err.Error()}
		}
		return IpcResponse{Ok: true, Data: daemon.GetStatus(ctx)}

	case "whois_local_port":
		var p struct {
			LocalPort int `json:"local_port"`
		}
		if err := json.Unmarshal(req.Params, &p); err != nil {
			return IpcResponse{Ok: false, Error: fmt.Sprintf("invalid whois_local_port params: %v", err)}
		}
		return IpcResponse{Ok: true, Data: daemon.WhoIsLocalPort(ctx, p.LocalPort)}

	case "whois_ip":
		var p struct {
			PeerIP string `json:"peer_ip"`
		}
		if err := json.Unmarshal(req.Params, &p); err != nil {
			return IpcResponse{Ok: false, Error: fmt.Sprintf("invalid whois_ip params: %v", err)}
		}
		return IpcResponse{Ok: true, Data: daemon.VerifySameOwnerRemote(ctx, p.PeerIP)}

	case "shutdown":
		if daemon.shutdownFn != nil {
			go daemon.shutdownFn()
		}
		return IpcResponse{Ok: true, Data: map[string]bool{"shutting_down": true}}

	default:
		return IpcResponse{Ok: false, Error: fmt.Sprintf("unknown method %q", req.Method)}
	}
}
