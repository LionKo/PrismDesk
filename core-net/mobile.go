//go:build ios

// SPDX-License-Identifier: GPL-3.0-only
// iPhone client only. Do not start Windows IPC, a TUN, or host listeners.
package main

import (
	"context"
	"crypto/tls"
	"errors"
	"net"
	"net/netip"
	"net/url"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tsnet"
)

type phonePeer struct {
	IP, Name, OS, Route string
	Online, Owned       bool
}

type phoneResult struct {
	State, Account, AuthURL, Error string
	Peers                          []phonePeer
	HostCert                       []byte
}

type phoneNetwork struct {
	mu     sync.Mutex
	server *tsnet.Server
	tunnel *phoneTunnel
}

var tailRange = netip.MustParsePrefix("100.64.0.0/10")

func phonePeers(st *ipnstate.Status) []phonePeer {
	var peers []phonePeer
	if st.BackendState != "Running" {
		return peers
	}
	for _, p := range st.Peer {
		if p == nil {
			continue
		}
		for _, ip := range p.TailscaleIPs {
			if !tailRange.Contains(ip) {
				continue
			}
			name := strings.TrimSpace(p.HostName)
			if name == "" {
				name = strings.Split(p.DNSName, ".")[0]
			}
			if name == "" {
				name = ip.String()
			}
			owned := st.Self != nil && st.Self.UserID > 0 && p.UserID == st.Self.UserID &&
				!p.ShareeNode && (p.Tags == nil || p.Tags.Len() == 0)
			route := ""
			if p.Online && p.Active {
				switch {
				case p.PeerRelay != "":
					route = "节点中继"
				case p.CurAddr != "" && !strings.HasPrefix(p.CurAddr, "derp"):
					route = "直连"
				case p.Relay != "":
					route = "中继"
				}
			}
			peers = append(peers, phonePeer{ip.String(), name, p.OS, route, p.Online, owned})
			break
		}
	}
	sort.Slice(peers, func(i, j int) bool {
		a, b := peers[i], peers[j]
		if a.Online != b.Online {
			return a.Online
		}
		if a.Name != b.Name {
			return a.Name < b.Name
		}
		return a.IP < b.IP
	})
	return peers
}

func allowedLoginURL(raw string) string {
	u, err := url.Parse(raw)
	if err != nil || u.Scheme != "https" || u.User != nil || u.Host != "login.tailscale.com" {
		return ""
	}
	return raw
}

// Bootstrap the same-owner host pin only over the authenticated tailnet, never
// via an OS socket or a local listener. This probe cannot send a client identity
// or application data. The iOS mTLS request checks the exact pin before pairing.
func ownerPin(ctx context.Context, server *tsnet.Server, peer phonePeer) []byte {
	if !peer.Owned {
		return nil
	}
	ctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	conn, err := server.Dial(ctx, "tcp", net.JoinHostPort(peer.IP, "47984"))
	if err != nil {
		return nil
	}
	defer conn.Close()
	secure := tls.Client(conn, &tls.Config{
		MinVersion: tls.VersionTLS12,
		// No Web PKI identity exists for a private IP. Require the host's
		// self-signature and validity in addition to tsnet peer authentication.
		InsecureSkipVerify: true,
		VerifyConnection: func(cs tls.ConnectionState) error {
			if len(cs.PeerCertificates) != 1 {
				return errors.New("unexpected certificate chain")
			}
			c := cs.PeerCertificates[0]
			if time.Now().Before(c.NotBefore) || time.Now().After(c.NotAfter) {
				return errors.New("host certificate expired")
			}
			return c.CheckSignature(c.SignatureAlgorithm, c.RawTBSCertificate, c.Signature)
		},
	})
	if secure.HandshakeContext(ctx) != nil {
		return nil
	}
	return secure.ConnectionState().PeerCertificates[0].Raw
}

func (n *phoneNetwork) request(op, arg string) (phoneResult, error) {
	n.mu.Lock()
	defer n.mu.Unlock()
	var result phoneResult
	if op == "close" || op == "logout" || op == "open" {
		if n.tunnel != nil {
			n.tunnel.stop()
			n.tunnel = nil
		}
		if op == "close" {
			return result, nil
		}
	}
	if n.server == nil {
		if op == "logout" {
			return result, nil
		}
		if op != "start" || arg == "" {
			return result, errors.New("请先启动内置 Tailscale")
		}
		quiet := func(string, ...any) {}
		srv := &tsnet.Server{Dir: arg, Hostname: "prismdesk-iphone", UserLogf: quiet, Logf: quiet}
		if err := srv.Start(); err != nil {
			return result, errors.New("无法启动内置组网，请检查网络后重试")
		}
		n.server = srv
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	lc, err := n.server.LocalClient()
	if err != nil {
		return result, errors.New("无法读取本机组网状态")
	}
	if op == "logout" {
		if err = lc.Logout(ctx); err != nil {
			return result, errors.New("退出失败，请联网重试")
		}
		_ = n.server.Close()
		n.server = nil
		result.State = "Off"
		return result, nil
	}
	st, err := lc.Status(ctx)
	if err != nil {
		return result, errors.New("暂时无法读取 Tailscale 状态")
	}
	if op == "login" && st.BackendState != "Running" && st.BackendState != "NeedsMachineAuth" && st.AuthURL == "" {
		if err = lc.StartLoginInteractive(ctx); err != nil {
			return result, errors.New("无法开始授权，请检查网络")
		}
	}
	result.State = st.BackendState
	if result.State != "Running" {
		result.AuthURL = allowedLoginURL(st.AuthURL)
	}
	if st.Self != nil {
		result.Account = st.User[st.Self.UserID].LoginName
	}
	result.Peers = phonePeers(st)
	if op == "open" {
		for _, p := range result.Peers {
			if p.IP != arg {
				continue
			}
			n.tunnel, err = listenPhone(p.IP, n.server.Dial)
			if err != nil {
				return result, err
			}
			return result, nil
		}
		return result, errors.New("当前网络中没有这台设备，请确认已登录正确的账号")
	}
	if op == "pin" && n.tunnel != nil && n.tunnel.peer == arg {
		for _, p := range result.Peers {
			if p.IP == arg && p.Owned {
				// Check the current owner again at pairing time, just as the
				// Windows host does for incoming clients. Fail closed to PIN.
				who, err := lc.WhoIs(ctx, net.JoinHostPort(p.IP, "47984"))
				if err == nil && who != nil && who.Node != nil && who.UserProfile != nil &&
					!who.Node.IsTagged() && !who.Node.IsWireGuardOnly && who.UserProfile.ID == st.Self.UserID {
					result.HostCert = ownerPin(ctx, n.server, p)
				}
				break
			}
		}
	}
	return result, nil
}

// A single foreground stream uses GameStream's original six ports on loopback.
// No address rewriting is required, even when RTSP headers span packets.
type phoneTunnel struct {
	peer   string
	cancel context.CancelFunc
	tcp    []net.Listener
	udp    []net.PacketConn
}

func (t *phoneTunnel) stop() {
	t.cancel()
	for _, l := range t.tcp {
		_ = l.Close()
	}
	for _, p := range t.udp {
		_ = p.Close()
	}
}

func listenPhone(ip string, dial DialFunc) (*phoneTunnel, error) {
	addr, err := netip.ParseAddr(ip)
	if err != nil || !tailRange.Contains(addr) {
		return nil, errors.New("无效的组网地址")
	}
	ctx, cancel := context.WithCancel(context.Background())
	t := &phoneTunnel{peer: ip, cancel: cancel}
	fail := func() (*phoneTunnel, error) {
		t.stop()
		return nil, errors.New("串流端口被占用，请断开其他串流后重试")
	}
	for _, port := range DefaultTCPPorts {
		l, err := net.Listen("tcp4", "127.0.0.1:"+strconv.Itoa(port))
		if err != nil {
			return fail()
		}
		t.tcp = append(t.tcp, l)
	}
	for _, port := range DefaultUDPPorts {
		p, err := net.ListenPacket("udp4", "127.0.0.1:"+strconv.Itoa(port))
		if err != nil {
			return fail()
		}
		t.udp = append(t.udp, p)
	}
	for i, l := range t.tcp {
		go ServeTCPRelay(ctx, "iPhone", l, net.JoinHostPort(ip, strconv.Itoa(DefaultTCPPorts[i])), dial, nil, nil)
	}
	for i, p := range t.udp {
		go ServeUDPRelay(ctx, "iPhone", p, net.JoinHostPort(ip, strconv.Itoa(DefaultUDPPorts[i])), dial, nil)
	}
	return t, nil
}
