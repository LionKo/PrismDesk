package main

import (
	"context"
	"errors"
	"fmt"
	"log"
	"net"
	"net/netip"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
	"sync"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
)

type NodeConfig struct {
	Role        string
	Hostname    string
	StateDir    string
	AuthKey     string
	ControlURL  string
	Ephemeral   bool
	OpenBrowser bool
	Verbose     bool
}

type EmbeddedNode struct {
	Server      *tsnet.Server
	LocalClient *local.Client
	SelfIP4     netip.Addr
	SelfIP6     netip.Addr
	SelfUserID  tailcfg.UserID
	SelfLogin   string
	TailnetName string
	StateDir    string
}

func defaultStateDir(role string) string {
	base := os.Getenv("LOCALAPPDATA")
	if base == "" {
		if d, err := os.UserConfigDir(); err == nil {
			base = d
		} else {
			base = os.TempDir()
		}
	}
	return filepath.Join(base, "PrismDesk", "tsnet-poc", role)
}

func defaultHostname(role string) string {
	host, _ := os.Hostname()
	host = strings.ToLower(strings.TrimSpace(host))
	var b strings.Builder
	for _, r := range host {
		if (r >= 'a' && r <= 'z') || (r >= '0' && r <= '9') || r == '-' {
			b.WriteRune(r)
		}
	}
	clean := strings.Trim(b.String(), "-")
	if clean == "" {
		clean = "win"
	}
	name := fmt.Sprintf("prismdesk-poc-%s-%s", role, clean)
	if len(name) > 60 {
		name = strings.TrimRight(name[:60], "-")
	}
	return name
}

func openURLInBrowser(u string) error {
	switch runtime.GOOS {
	case "windows":
		return exec.Command("rundll32", "url.dll,FileProtocolHandler", u).Start()
	case "darwin":
		return exec.Command("open", u).Start()
	default:
		return exec.Command("xdg-open", u).Start()
	}
}

// StartEmbeddedNode boots an isolated tsnet node, watches for OAuth AuthURLs if login is needed,
// and waits until the node reaches Running state with an assigned Tailscale IP.
func StartEmbeddedNode(ctx context.Context, cfg NodeConfig) (*EmbeddedNode, error) {
	if cfg.Role == "" {
		cfg.Role = "node"
	}
	if cfg.Hostname == "" {
		cfg.Hostname = defaultHostname(cfg.Role)
	}
	if cfg.StateDir == "" {
		cfg.StateDir = defaultStateDir(cfg.Role)
	}
	if err := os.MkdirAll(cfg.StateDir, 0o700); err != nil {
		return nil, fmt.Errorf("create state dir %s: %w", cfg.StateDir, err)
	}

	srv := &tsnet.Server{
		Hostname:   cfg.Hostname,
		Dir:        cfg.StateDir,
		AuthKey:    cfg.AuthKey,
		ControlURL: cfg.ControlURL,
		Ephemeral:  cfg.Ephemeral,
	}
	if cfg.Verbose {
		srv.Logf = log.Printf
	} else {
		srv.Logf = func(string, ...any) {}
	}
	srv.UserLogf = func(format string, args ...any) {
		msg := strings.TrimSpace(fmt.Sprintf(format, args...))
		if msg != "" {
			log.Printf("[tsnet] %s", msg)
		}
	}

	log.Printf("[tsnet] 正在启动内置节点 hostname=%s state=%s (ephemeral=%v)...",
		cfg.Hostname, cfg.StateDir, cfg.Ephemeral)

	if err := srv.Start(); err != nil {
		return nil, fmt.Errorf("tsnet.Start: %w", err)
	}

	lc, err := srv.LocalClient()
	if err != nil {
		_ = srv.Close()
		return nil, fmt.Errorf("tsnet.LocalClient: %w", err)
	}

	// Watch IPN bus so we surface OAuth BrowseToURL cleanly like an in-app login flow.
	watchCtx, cancelWatch := context.WithCancel(ctx)
	defer cancelWatch()

	var printedURLMu sync.Mutex
	lastURL := ""
	go func() {
		watcher, werr := lc.WatchIPNBus(watchCtx, ipn.NotifyInitialState)
		if werr != nil {
			return
		}
		defer watcher.Close()
		for {
			n, nerr := watcher.Next()
			if nerr != nil {
				return
			}
			if n.BrowseToURL != nil && *n.BrowseToURL != "" {
				u := *n.BrowseToURL
				printedURLMu.Lock()
				already := (u == lastURL)
				lastURL = u
				printedURLMu.Unlock()
				if !already {
					fmt.Printf("\n============================================================\n")
					fmt.Printf("[PrismDesk 内置 Tailscale 登录]\n")
					fmt.Printf("请在浏览器中完成授权（无需安装外部 Tailscale）：\n  %s\n", u)
					fmt.Printf("============================================================\n\n")
					if cfg.OpenBrowser {
						if berr := openURLInBrowser(u); berr != nil {
							log.Printf("[tsnet] 自动打开浏览器失败（请手动复制上方链接）: %v", berr)
						}
					}
				}
			}
		}
	}()

	startUp := time.Now()
	st, err := srv.Up(ctx)
	if err != nil {
		_ = srv.Close()
		return nil, fmt.Errorf("tsnet.Up: %w", err)
	}

	ip4, ip6 := srv.TailscaleIPs()
	var selfUID tailcfg.UserID
	var selfLogin string
	var tailnet string
	if st != nil {
		if st.CurrentTailnet != nil {
			tailnet = st.CurrentTailnet.Name
		}
		if st.Self != nil {
			selfUID = st.Self.UserID
			if u, ok := st.User[selfUID]; ok {
				selfLogin = u.LoginName
			}
		}
	}

	log.Printf("[tsnet] 节点已上线 (耗时 %s): IPv4=%s IPv6=%s tailnet=%s account=%s (uid=%d)",
		time.Since(startUp).Round(time.Millisecond), ip4, ip6, tailnet, selfLogin, selfUID)

	return &EmbeddedNode{
		Server:      srv,
		LocalClient: lc,
		SelfIP4:     ip4,
		SelfIP6:     ip6,
		SelfUserID:  selfUID,
		SelfLogin:   selfLogin,
		TailnetName: tailnet,
		StateDir:    cfg.StateDir,
	}, nil
}

func (n *EmbeddedNode) Close() error {
	if n == nil || n.Server == nil {
		return nil
	}
	return n.Server.Close()
}

// PrintPeers lists peers visible in the embedded tailnet node (same data PrismDesk UI needs).
func (n *EmbeddedNode) PrintPeers(ctx context.Context) error {
	st, err := n.LocalClient.Status(ctx)
	if err != nil {
		return err
	}
	peers := make([]*ipnstate.PeerStatus, 0, len(st.Peer))
	for _, p := range st.Peer {
		peers = append(peers, p)
	}
	sort.Slice(peers, func(i, j int) bool {
		if peers[i].Online != peers[j].Online {
			return peers[i].Online
		}
		return strings.ToLower(peers[i].HostName) < strings.ToLower(peers[j].HostName)
	})

	fmt.Printf("\n--- Tailnet 设备列表 (%s, 共 %d 台对端) ---\n", n.TailnetName, len(peers))
	for _, p := range peers {
		ip := ""
		for _, a := range p.TailscaleIPs {
			if a.Is4() {
				ip = a.String()
				break
			}
		}
		if ip == "" && len(p.TailscaleIPs) > 0 {
			ip = p.TailscaleIPs[0].String()
		}
		state := "OFFLINE"
		if p.Online {
			state = "ONLINE "
		}
		path := "Unknown"
		if p.CurAddr != "" {
			path = "Direct(" + p.CurAddr + ")"
		} else if p.Relay != "" {
			path = "DERP(" + p.Relay + ")"
		}
		sameOwner := p.UserID == n.SelfUserID && !p.ShareeNode && (p.Tags == nil || p.Tags.Len() == 0)
		fmt.Printf("  [%s] %-24s %-15s os=%-8s sameOwner=%-5v path=%s\n",
			state, p.HostName, ip, p.OS, sameOwner, path)
	}
	fmt.Println()
	return nil
}

// ResolvePeerIP resolves a peer IP or short hostname / MagicDNS name from the embedded node's peer map.
func (n *EmbeddedNode) ResolvePeerIP(ctx context.Context, target string) (netip.Addr, string, error) {
	trimmed := strings.TrimSpace(target)
	if addr, err := netip.ParseAddr(trimmed); err == nil {
		return addr, trimmed, nil
	}

	st, err := n.LocalClient.Status(ctx)
	if err != nil {
		return netip.Addr{}, "", err
	}
	needle := strings.ToLower(strings.TrimSuffix(trimmed, "."))
	for _, p := range st.Peer {
		host := strings.ToLower(strings.TrimSpace(p.HostName))
		dns := strings.ToLower(strings.TrimSuffix(strings.TrimSpace(p.DNSName), "."))
		shortDNS := strings.Split(dns, ".")[0]
		if needle == host || needle == dns || needle == shortDNS {
			for _, ip := range p.TailscaleIPs {
				if ip.Is4() {
					return ip, p.HostName, nil
				}
			}
			if len(p.TailscaleIPs) > 0 {
				return p.TailscaleIPs[0], p.HostName, nil
			}
		}
	}
	return netip.Addr{}, "", fmt.Errorf("未在当前 tailnet 中找到对端节点 %q", target)
}

// VerifySameOwner performs in-process Tailscale WhoIs verification (zero external tailscale.exe).
// Mirrors the strict policy of core-host/src/tailscale_whois.rs:
// - must match exact SelfUserID
// - reject tagged nodes
// - reject external shared (ShareeNode) nodes
func (n *EmbeddedNode) VerifySameOwner(ctx context.Context, remoteAddr string) (string, error) {
	t0 := time.Now()
	who, err := n.LocalClient.WhoIs(ctx, remoteAddr)
	elapsed := time.Since(t0)
	if err != nil {
		return "", fmt.Errorf("WhoIs(%s) failed: %w", remoteAddr, err)
	}
	if who == nil || who.Node == nil {
		return "", errors.New("WhoIs returned empty node")
	}
	if who.Node.IsTagged() {
		return "", fmt.Errorf("rejected tagged node %q", who.Node.ComputedName)
	}
	if who.Node.IsWireGuardOnly {
		return "", fmt.Errorf("rejected wireguard-only node %q", who.Node.ComputedName)
	}
	if who.UserProfile == nil || who.UserProfile.ID <= 0 {
		return "", errors.New("peer missing valid UserProfile")
	}
	if who.UserProfile.ID != n.SelfUserID {
		return "", fmt.Errorf("peer UserID (%d / %s) != self UserID (%d / %s)",
			who.UserProfile.ID, who.UserProfile.LoginName, n.SelfUserID, n.SelfLogin)
	}

	// Double-check ShareeNode via peer status if IP is present
	hostOnly, _, splitErr := net.SplitHostPort(remoteAddr)
	if splitErr != nil {
		hostOnly = remoteAddr
	}
	if peerIP, perr := netip.ParseAddr(hostOnly); perr == nil {
		if st, serr := n.LocalClient.StatusWithoutPeers(ctx); serr == nil && st != nil {
			_ = st
		}
		if st, serr := n.LocalClient.Status(ctx); serr == nil && st != nil {
			for _, p := range st.Peer {
				for _, ip := range p.TailscaleIPs {
					if ip == peerIP && p.ShareeNode {
						return "", fmt.Errorf("rejected external ShareeNode %q", p.HostName)
					}
				}
			}
		}
	}

	return fmt.Sprintf("same-owner=%s node=%s whois=%s",
		who.UserProfile.LoginName, who.Node.ComputedName, elapsed.Round(time.Microsecond)), nil
}

// PingPeer sends a Disco ping over the embedded tsnet engine to check Direct vs DERP latency.
func (n *EmbeddedNode) PingPeer(ctx context.Context, ip netip.Addr) (*ipnstate.PingResult, error) {
	pingCtx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	return n.LocalClient.Ping(pingCtx, ip, tailcfg.PingDisco)
}
