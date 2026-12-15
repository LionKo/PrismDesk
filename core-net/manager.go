package main

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"log"
	"net"
	"net/netip"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
)

// PeerSnapshot mirrors src-tauri/src/models.rs TailscalePeer for seamless JSON compatibility.
type PeerSnapshot struct {
	ID              string   `json:"id"`
	Hostname        string   `json:"hostname"`
	DNSName         string   `json:"dns_name"`
	TailscaleIP     string   `json:"tailscale_ip"`
	OS              string   `json:"os"`
	Online          bool     `json:"online"`
	Active          bool     `json:"active"`
	ConnectionType  string   `json:"connection_type"`
	Relay           *string  `json:"relay"`
	TailscaleRTTMs  *float64 `json:"tailscale_rtt_ms"`
	IsSelf          bool     `json:"is_self"`
	TaildropCapable bool     `json:"taildrop_capable"`
	Paired          bool     `json:"paired"`
	LastSeen        *string  `json:"last_seen"`
}

type TunnelInfo struct {
	PeerIP      string `json:"peer_ip"`
	LocalBindIP string `json:"local_bind_ip"`
	HTTPPort    int    `json:"http_port"`
	HTTPSPort   int    `json:"https_port"`
	RTSPPort    int    `json:"rtsp_port"`
	VideoPort   int    `json:"video_port"`
	ControlPort int    `json:"control_port"`
	AudioPort   int    `json:"audio_port"`
}

type DaemonStatus struct {
	Running                       bool           `json:"running"`
	LoggedIn                      bool           `json:"logged_in"`
	NeedsLogin                    bool           `json:"needs_login"`
	NeedsApproval                 bool           `json:"needs_approval"`
	BackendState                  string         `json:"backend_state"`
	ProviderMode                  string         `json:"provider_mode"` // "embedded_tsnet" | "headscale"
	ControlURL                    string         `json:"control_url"`
	AuthURL                       *string        `json:"auth_url"`
	AccountEmail                  *string        `json:"account_email"`
	TailnetName                   *string        `json:"tailnet_name"`
	SelfNode                      *PeerSnapshot  `json:"self_node"`
	Peers                         []PeerSnapshot `json:"peers"`
	HostRelayActive               bool           `json:"host_relay_active"`
	ActiveTunnels                 []TunnelInfo   `json:"active_tunnels"`
	TunActive                     bool           `json:"tun_active"`
	TunAdapterName                *string        `json:"tun_adapter_name"`
	TunCapable                    bool           `json:"tun_capable"`
	TunBlockedReason              *string        `json:"tun_blocked_reason"`
	SystemTailscaleServiceRunning bool           `json:"system_tailscale_service_running"`
	Error                         *string        `json:"error"`
}

type PingPeerResponse struct {
	HostIP         string   `json:"host_ip"`
	Reachable      bool     `json:"reachable"`
	TailscaleRTTMs *float64 `json:"tailscale_rtt_ms"`
	ConnectionType string   `json:"connection_type"`
	Relay          *string  `json:"relay"`
	RawOutput      string   `json:"raw_output"`
	Error          *string  `json:"error"`
}

type WhoIsVerifiedResponse struct {
	Verified    bool   `json:"verified"`
	Hostname    string `json:"hostname"`
	DNSName     string `json:"dns_name"`
	IP          string `json:"ip"`
	UserID      int64  `json:"user_id"`
	LoginName   string `json:"login_name"`
	TailnetName string `json:"tailnet_name"`
	Error       string `json:"error,omitempty"`
}

type StartLoginParams struct {
	ControlURL  string `json:"control_url"`
	AuthKey     string `json:"auth_key"`
	Hostname    string `json:"hostname"`
	OpenBrowser bool   `json:"open_browser"`
	TunMode     *bool  `json:"tun_mode,omitempty"`
}

type StartLoginResponse struct {
	AlreadyLoggedIn bool    `json:"already_logged_in"`
	AuthURL         *string `json:"auth_url"`
	BackendState    string  `json:"backend_state"`
	Message         string  `json:"message"`
}

type HostRelayConfig struct {
	Enabled     bool   `json:"enabled"`
	TargetHost  string `json:"target_host"`
	HTTPPort    int    `json:"http_port"`
	HTTPSPort   int    `json:"https_port"`
	RTSPPort    int    `json:"rtsp_port"`
	VideoPort   int    `json:"video_port"`
	ControlPort int    `json:"control_port"`
	AudioPort   int    `json:"audio_port"`
}

type activeClientTunnel struct {
	info   TunnelInfo
	cancel context.CancelFunc
	stats  *RelayStats
}

type NetDaemon struct {
	baseStateDir string
	defaultHost  string
	verbose      bool

	mu              sync.Mutex
	srv             *tsnet.Server
	tunEng          *WintunEngine
	tunDesired      bool
	lc              *local.Client
	watchCancel     context.CancelFunc
	controlURL      string
	hostname        string
	lastAuthURL     string
	lastBackend     string
	lastErr         string
	tunnels         map[string]*activeClientTunnel
	usedLoopbackOct map[byte]string
	hostRelayWant   HostRelayConfig
	hostRelayActive bool
	hostRelayCancel context.CancelFunc
	hostRelayStats  *RelayStats
	peerTracker     *ForwardedPeerTracker
	shutdownFn      context.CancelFunc
}

func defaultDaemonStateRoot() string {
	if custom := strings.TrimSpace(os.Getenv("PRISMDESK_DATA_DIR")); custom != "" {
		return filepath.Join(custom, "tsnet-state")
	}
	base := os.Getenv("LOCALAPPDATA")
	if base == "" {
		if d, err := os.UserConfigDir(); err == nil {
			base = d
		} else {
			base = os.TempDir()
		}
	}
	return filepath.Join(base, "PrismDesk", "tsnet-state")
}

func formatEmbeddedHostname(osHost string) string {
	host := strings.ToLower(strings.TrimSpace(osHost))
	var b strings.Builder
	for _, r := range host {
		if (r >= 'a' && r <= 'z') || (r >= '0' && r <= '9') || r == '-' {
			b.WriteRune(r)
		}
	}
	clean := strings.Trim(b.String(), "-")
	if clean == "" {
		clean = "pc"
	}
	name := "pd-" + clean
	if len(name) > 60 {
		name = strings.TrimRight(name[:60], "-")
	}
	return name
}

func defaultEmbeddedHostname() string {
	host, _ := os.Hostname()
	return formatEmbeddedHostname(host)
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

func NewNetDaemon(stateDir, hostname string, verbose bool, shutdownFn context.CancelFunc) *NetDaemon {
	if strings.TrimSpace(stateDir) == "" {
		stateDir = defaultDaemonStateRoot()
	}
	if strings.TrimSpace(hostname) == "" {
		hostname = defaultEmbeddedHostname()
	}
	return &NetDaemon{
		baseStateDir:    stateDir,
		defaultHost:     hostname,
		verbose:         verbose,
		tunnels:         make(map[string]*activeClientTunnel),
		usedLoopbackOct: make(map[byte]string),
		hostRelayStats:  &RelayStats{},
		peerTracker:     NewForwardedPeerTracker(),
		shutdownFn:      shutdownFn,
	}
}

func (d *NetDaemon) stateDirForControlURL(controlURL string) string {
	trimmed := strings.TrimSpace(controlURL)
	if trimmed == "" {
		return filepath.Join(d.baseStateDir, "tailscale")
	}
	// Separate state directory for Headscale / custom control servers so official Tailscale keys stay intact.
	return filepath.Join(d.baseStateDir, "headscale")
}

func (d *NetDaemon) providerModeLocked() string {
	if strings.TrimSpace(d.controlURL) != "" {
		return "headscale"
	}
	return "embedded_tsnet"
}

func (d *NetDaemon) stopLocked() {
	d.stopHostRelayLocked()
	for k, tun := range d.tunnels {
		tun.cancel()
		delete(d.tunnels, k)
	}
	d.usedLoopbackOct = make(map[byte]string)
	if d.watchCancel != nil {
		d.watchCancel()
		d.watchCancel = nil
	}
	if d.tunEng != nil {
		_ = d.tunEng.Close()
		d.tunEng = nil
	}
	if d.srv != nil {
		_ = d.srv.Close()
		d.srv = nil
	}
	d.lc = nil
	d.lastAuthURL = ""
	d.lastBackend = "Stopped"
}

func (d *NetDaemon) SetTunDesired(enabled bool) {
	d.mu.Lock()
	d.tunDesired = enabled
	d.mu.Unlock()
}

// SwitchTunMode transitions the running daemon cleanly between Wintun OS-level TUN mode
// and user-space tsnet mode (reusing the exact same state directory / node identity).
func (d *NetDaemon) SwitchTunMode(enabled bool, controlURL string) error {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.tunDesired = enabled
	if strings.TrimSpace(controlURL) != "" {
		d.controlURL = strings.TrimSpace(controlURL)
	}
	hasEngine := d.srv != nil || d.tunEng != nil
	currentlyTun := d.tunEng != nil
	if hasEngine && currentlyTun == enabled {
		return nil
	}
	ctrl := d.controlURL
	host := d.hostname
	d.stopLocked()
	return d.ensureStartedLocked(ctrl, "", host)
}

func (d *NetDaemon) Close() {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.stopLocked()
}

// EnsureStarted starts either WintunEngine (when tunDesired==true) or tsnet.Server.
func (d *NetDaemon) EnsureStarted(controlURL, authKey, hostname string) error {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.ensureStartedLocked(controlURL, authKey, hostname)
}

func (d *NetDaemon) ensureStartedLocked(controlURL, authKey, hostname string) error {
	controlURL = strings.TrimSpace(controlURL)
	hostname = strings.TrimSpace(hostname)
	if hostname == "" {
		hostname = d.defaultHost
	}

	hasRunning := d.srv != nil || d.tunEng != nil
	currentlyTun := d.tunEng != nil
	if hasRunning {
		if d.controlURL == controlURL && currentlyTun == d.tunDesired && (authKey == "" || d.lastBackend == "Running") {
			return nil
		}
		d.stopLocked()
	}

	dir := d.stateDirForControlURL(controlURL)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		d.lastErr = fmt.Sprintf("创建状态目录失败: %v", err)
		return err
	}

	var lc *local.Client
	var watchToken any
	if d.tunDesired {
		logf := func(string, ...any) {}
		if d.verbose {
			logf = log.Printf
		}
		eng, err := StartWintunEngine(WintunEngineConfig{
			Hostname:    hostname,
			StateDir:    dir,
			ControlURL:  controlURL,
			AuthKey:     strings.TrimSpace(authKey),
			AdapterName: DefaultWintunAdapterName,
			Logf:        logf,
		})
		if err != nil {
			d.lastErr = err.Error()
			return err
		}
		d.tunEng = eng
		lc = eng.LocalClient()
		watchToken = eng
		log.Printf("[core-net] 已启动 Wintun 整机虚拟网卡模式 (adapter=%s, state=%s)", eng.AdapterName(), dir)
	} else {
		srv := &tsnet.Server{
			Hostname:   hostname,
			Dir:        dir,
			ControlURL: controlURL,
			AuthKey:    strings.TrimSpace(authKey),
		}
		if d.verbose {
			srv.Logf = log.Printf
		} else {
			srv.Logf = func(string, ...any) {}
		}
		srv.UserLogf = func(format string, args ...any) {
			msg := strings.TrimSpace(fmt.Sprintf(format, args...))
			if msg != "" {
				log.Printf("[core-net] %s", msg)
			}
		}

		if err := srv.Start(); err != nil {
			d.lastErr = fmt.Sprintf("启动内置 tsnet 失败: %v", err)
			return err
		}
		var err error
		lc, err = srv.LocalClient()
		if err != nil {
			_ = srv.Close()
			d.lastErr = fmt.Sprintf("获取 tsnet LocalClient 失败: %v", err)
			return err
		}
		d.srv = srv
		watchToken = srv
	}

	d.lc = lc
	d.controlURL = controlURL
	d.hostname = hostname
	d.lastAuthURL = ""
	d.lastBackend = "Starting"
	d.lastErr = ""

	watchCtx, watchCancel := context.WithCancel(context.Background())
	d.watchCancel = watchCancel
	go d.watchIPNLoop(watchCtx, watchToken, lc)
	return nil
}

func (d *NetDaemon) watchIPNLoop(ctx context.Context, engineToken any, lc *local.Client) {
	watcher, err := lc.WatchIPNBus(ctx, ipn.NotifyInitialState)
	if err != nil {
		return
	}
	defer watcher.Close()

	for {
		n, err := watcher.Next()
		if err != nil {
			return
		}
		d.mu.Lock()
		sameEngine := (d.srv != nil && any(d.srv) == engineToken) || (d.tunEng != nil && any(d.tunEng) == engineToken)
		if !sameEngine {
			d.mu.Unlock()
			return
		}
		if n.BrowseToURL != nil {
			d.lastAuthURL = strings.TrimSpace(*n.BrowseToURL)
		}
		if n.State != nil {
			st := n.State.String()
			d.lastBackend = st
			if st == "Running" {
				d.lastAuthURL = ""
				d.lastErr = ""
				if d.srv != nil && d.hostRelayWant.Enabled && !d.hostRelayActive {
					go d.applyHostRelayAsync()
				}
			}
		}
		d.mu.Unlock()
	}
}

func (d *NetDaemon) applyHostRelayAsync() {
	d.mu.Lock()
	cfg := d.hostRelayWant
	d.mu.Unlock()
	if cfg.Enabled {
		_ = d.SetHostRelay(cfg)
	}
}

func strPtrIfNonEmpty(s string) *string {
	t := strings.TrimSpace(s)
	if t == "" {
		return nil
	}
	return &t
}

func preferredIP(ips []netip.Addr) string {
	for _, a := range ips {
		if a.Is4() {
			return a.String()
		}
	}
	if len(ips) > 0 {
		return ips[0].String()
	}
	return ""
}

func classifyPeer(p *ipnstate.PeerStatus, isSelf bool, online bool) (string, *string) {
	relay := strPtrIfNonEmpty(p.Relay)
	if isSelf {
		if online {
			return "direct", relay
		}
		return "unknown", nil
	}
	if !online {
		return "unknown", nil
	}
	if p.PeerRelay != "" {
		pr := p.PeerRelay
		return "peer_relay", &pr
	}
	if p.CurAddr != "" {
		lower := strings.ToLower(p.CurAddr)
		if strings.HasPrefix(lower, "derp") {
			return "derp", relay
		}
		return "direct", relay
	}
	if relay != nil {
		return "derp", relay
	}
	return "unknown", nil
}

func resolvePeerDisplayName(hostName, dnsName, tailscaleIP, fallbackID string) string {
	host := strings.TrimSpace(hostName)
	dnsShort := ""
	if trimmedDNS := strings.TrimRight(strings.TrimSpace(dnsName), "."); trimmedDNS != "" {
		dnsShort = strings.TrimSpace(strings.Split(trimmedDNS, ".")[0])
	}
	if dnsShort != "" {
		if host != "" && strings.EqualFold(dnsShort, host) {
			return host
		}
		return dnsShort
	}
	if host != "" {
		return host
	}
	if ip := strings.TrimSpace(tailscaleIP); ip != "" {
		return ip
	}
	return strings.TrimSpace(fallbackID)
}

func toPeerSnapshot(p *ipnstate.PeerStatus, fallbackID string, isSelf bool, selfUID tailcfg.UserID, backendRunning bool) PeerSnapshot {
	id := string(p.ID)
	if id == "" {
		id = fallbackID
	}
	ip := preferredIP(p.TailscaleIPs)
	hostname := resolvePeerDisplayName(p.HostName, p.DNSName, ip, id)
	osName := strings.TrimSpace(p.OS)
	if osName == "" {
		osName = "unknown"
	}
	online := p.Online
	active := p.Active
	if isSelf {
		online = backendRunning
		active = online
	}
	connType, relay := classifyPeer(p, isSelf, online)
	var lastSeen *string
	if !online && !p.LastSeen.IsZero() {
		ls := p.LastSeen.UTC().Format(time.RFC3339)
		lastSeen = &ls
	}
	hasTags := p.Tags != nil && p.Tags.Len() > 0
	taildropCapable := !isSelf && online && !hasTags && !p.ShareeNode && selfUID > 0 && p.UserID == selfUID

	return PeerSnapshot{
		ID:              id,
		Hostname:        hostname,
		DNSName:         p.DNSName,
		TailscaleIP:     ip,
		OS:              osName,
		Online:          online,
		Active:          active,
		ConnectionType:  connType,
		Relay:           relay,
		TailscaleRTTMs:  nil,
		IsSelf:          isSelf,
		TaildropCapable: taildropCapable,
		Paired:          false, // Rust layer enriches paired status from unified prismdesk.json
		LastSeen:        lastSeen,
	}
}

func (d *NetDaemon) GetStatus(ctx context.Context) DaemonStatus {
	tunCapable, tunBlocked, sysTsRunning := CheckTunPrerequisites()

	d.mu.Lock()
	lc := d.lc
	providerMode := d.providerModeLocked()
	controlURL := d.controlURL
	authURL := strPtrIfNonEmpty(d.lastAuthURL)
	tunActive := d.tunEng != nil
	var tunAdapterName *string
	if d.tunEng != nil {
		tunAdapterName = strPtrIfNonEmpty(d.tunEng.AdapterName())
	}
	hostRelayActive := d.hostRelayActive || tunActive
	lastErr := strPtrIfNonEmpty(d.lastErr)
	tunnels := make([]TunnelInfo, 0, len(d.tunnels))
	for _, t := range d.tunnels {
		tunnels = append(tunnels, t.info)
	}
	d.mu.Unlock()

	sort.Slice(tunnels, func(i, j int) bool { return tunnels[i].PeerIP < tunnels[j].PeerIP })

	if lc == nil {
		return DaemonStatus{
			Running:                       false,
			LoggedIn:                      false,
			NeedsLogin:                    true,
			BackendState:                  "Stopped",
			ProviderMode:                  providerMode,
			ControlURL:                    controlURL,
			AuthURL:                       authURL,
			Peers:                         []PeerSnapshot{},
			HostRelayActive:               false,
			ActiveTunnels:                 tunnels,
			TunActive:                     tunActive,
			TunAdapterName:                tunAdapterName,
			TunCapable:                    tunCapable,
			TunBlockedReason:              strPtrIfNonEmpty(tunBlocked),
			SystemTailscaleServiceRunning: sysTsRunning,
			Error:                         lastErr,
		}
	}

	qctx, cancel := context.WithTimeout(ctx, 4*time.Second)
	defer cancel()
	st, err := lc.Status(qctx)
	if err != nil {
		msg := fmt.Sprintf("查询内置 tsnet 状态失败: %v", err)
		return DaemonStatus{
			Running:                       false,
			LoggedIn:                      false,
			NeedsLogin:                    false,
			BackendState:                  "Error",
			ProviderMode:                  providerMode,
			ControlURL:                    controlURL,
			AuthURL:                       authURL,
			Peers:                         []PeerSnapshot{},
			HostRelayActive:               hostRelayActive,
			ActiveTunnels:                 tunnels,
			TunActive:                     tunActive,
			TunAdapterName:                tunAdapterName,
			TunCapable:                    tunCapable,
			TunBlockedReason:              strPtrIfNonEmpty(tunBlocked),
			SystemTailscaleServiceRunning: sysTsRunning,
			Error:                         &msg,
		}
	}

	backend := strings.TrimSpace(st.BackendState)
	if st.AuthURL != "" {
		u := strings.TrimSpace(st.AuthURL)
		authURL = &u
		d.mu.Lock()
		d.lastAuthURL = u
		d.mu.Unlock()
	}

	running := backend == "Running" || backend == "NeedsLogin" || backend == "NeedsMachineAuth" || backend == "Starting"
	needsLogin := backend == "NeedsLogin"
	needsApproval := backend == "NeedsMachineAuth"
	loggedIn := backend == "Running" || backend == "NeedsMachineAuth"

	var tailnetName *string
	if st.CurrentTailnet != nil {
		tailnetName = strPtrIfNonEmpty(st.CurrentTailnet.Name)
	}
	if tailnetName == nil {
		tailnetName = strPtrIfNonEmpty(st.MagicDNSSuffix)
	}

	var selfUID tailcfg.UserID
	var accountEmail *string
	var selfNode *PeerSnapshot
	if st.Self != nil {
		selfUID = st.Self.UserID
		if profile, ok := st.User[selfUID]; ok {
			accountEmail = strPtrIfNonEmpty(profile.LoginName)
		}
		sn := toPeerSnapshot(st.Self, "self", true, selfUID, backend == "Running")
		selfNode = &sn
	}

	peers := make([]PeerSnapshot, 0, len(st.Peer))
	for k, p := range st.Peer {
		if p == nil {
			continue
		}
		peers = append(peers, toPeerSnapshot(p, k.String(), false, selfUID, false))
	}
	sort.Slice(peers, func(i, j int) bool {
		if peers[i].Online != peers[j].Online {
			return peers[i].Online
		}
		return strings.ToLower(peers[i].Hostname) < strings.ToLower(peers[j].Hostname)
	})

	var statusErr *string
	switch backend {
	case "NeedsLogin":
		msg := "请点击登录按钮完成内置 Tailscale 账号授权。"
		statusErr = &msg
	case "NeedsMachineAuth":
		msg := "当前内置节点正在等待 Tailnet 管理员审批（NeedsMachineAuth）。"
		statusErr = &msg
	case "Stopped":
		msg := "内置 Tailscale 引擎已停止。"
		statusErr = &msg
	}

	if backend == "Running" {
		d.mu.Lock()
		wantHost := d.srv != nil && d.hostRelayWant.Enabled && !d.hostRelayActive
		d.mu.Unlock()
		if wantHost {
			go d.applyHostRelayAsync()
		}
	}

	return DaemonStatus{
		Running:                       running,
		LoggedIn:                      loggedIn,
		NeedsLogin:                    needsLogin,
		NeedsApproval:                 needsApproval,
		BackendState:                  backend,
		ProviderMode:                  providerMode,
		ControlURL:                    controlURL,
		AuthURL:                       authURL,
		AccountEmail:                  accountEmail,
		TailnetName:                   tailnetName,
		SelfNode:                      selfNode,
		Peers:                         peers,
		HostRelayActive:               hostRelayActive,
		ActiveTunnels:                 tunnels,
		TunActive:                     tunActive,
		TunAdapterName:                tunAdapterName,
		TunCapable:                    tunCapable,
		TunBlockedReason:              strPtrIfNonEmpty(tunBlocked),
		SystemTailscaleServiceRunning: sysTsRunning,
		Error:                         statusErr,
	}
}

func (d *NetDaemon) StartLogin(ctx context.Context, p StartLoginParams) (StartLoginResponse, error) {
	if p.TunMode != nil {
		d.SetTunDesired(*p.TunMode)
	}
	if err := d.EnsureStarted(p.ControlURL, p.AuthKey, p.Hostname); err != nil {
		return StartLoginResponse{}, err
	}

	d.mu.Lock()
	lc := d.lc
	d.mu.Unlock()
	if lc == nil {
		return StartLoginResponse{}, errors.New("内置 tsnet 客户端未就绪")
	}

	// Check current state first
	st, err := lc.Status(ctx)
	if err == nil && st != nil && st.BackendState == "Running" {
		return StartLoginResponse{
			AlreadyLoggedIn: true,
			BackendState:    st.BackendState,
			Message:         "内置 Tailscale 已登录并在线。",
		}, nil
	}

	// Trigger interactive login if no AuthKey was supplied
	if strings.TrimSpace(p.AuthKey) == "" {
		_ = lc.StartLoginInteractive(ctx)
	}

	// Wait up to 12 seconds for either Running (cached credentials/authkey) or a fresh AuthURL.
	deadline := time.Now().Add(12 * time.Second)
	for time.Now().Before(deadline) {
		if ctx.Err() != nil {
			return StartLoginResponse{}, ctx.Err()
		}
		st, err = lc.Status(ctx)
		if err == nil && st != nil {
			if st.BackendState == "Running" {
				return StartLoginResponse{
					AlreadyLoggedIn: true,
					BackendState:    st.BackendState,
					Message:         "内置 Tailscale 登录成功并已上线。",
				}, nil
			}
			authURL := strings.TrimSpace(st.AuthURL)
			if authURL == "" {
				d.mu.Lock()
				authURL = d.lastAuthURL
				d.mu.Unlock()
			}
			if authURL != "" {
				if p.OpenBrowser {
					if berr := openURLInBrowser(authURL); berr != nil {
						log.Printf("[core-net] 自动打开浏览器失败: %v", berr)
					}
				}
				return StartLoginResponse{
					AlreadyLoggedIn: false,
					AuthURL:         &authURL,
					BackendState:    st.BackendState,
					Message:         "已生成 Tailscale 授权登录链接，请在浏览器中完成登录。",
				}, nil
			}
		}
		time.Sleep(200 * time.Millisecond)
	}

	cur := d.GetStatus(ctx)
	return StartLoginResponse{
		AlreadyLoggedIn: cur.LoggedIn,
		AuthURL:         cur.AuthURL,
		BackendState:    cur.BackendState,
		Message:         "正在等待 Tailscale 控制面返回登录链接，请稍候重试。",
	}, nil
}

func (d *NetDaemon) Logout(ctx context.Context) error {
	d.mu.Lock()
	lc := d.lc
	d.stopHostRelayLocked()
	for k, tun := range d.tunnels {
		tun.cancel()
		delete(d.tunnels, k)
	}
	d.usedLoopbackOct = make(map[byte]string)
	d.lastAuthURL = ""
	d.mu.Unlock()

	if lc == nil {
		return nil
	}
	lctx, cancel := context.WithTimeout(ctx, 8*time.Second)
	defer cancel()
	return lc.Logout(lctx)
}

func (d *NetDaemon) PingPeer(ctx context.Context, target string) (PingPeerResponse, error) {
	return d.probePeer(ctx, target, false)
}

func (d *NetDaemon) probePeer(ctx context.Context, target string, single bool) (PingPeerResponse, error) {
	trimmed := strings.TrimSpace(target)
	if trimmed == "" {
		return PingPeerResponse{}, errors.New("目标地址不能为空")
	}

	d.mu.Lock()
	lc := d.lc
	d.mu.Unlock()
	if lc == nil {
		return PingPeerResponse{}, errors.New("内置 Tailscale 引擎未启动")
	}

	ip, err := netip.ParseAddr(trimmed)
	if err != nil {
		// Resolve hostname from peer table
		st, serr := lc.Status(ctx)
		if serr != nil {
			return PingPeerResponse{}, serr
		}
		needle := strings.ToLower(strings.TrimSuffix(trimmed, "."))
		found := false
		for _, p := range st.Peer {
			host := strings.ToLower(strings.TrimSpace(p.HostName))
			dns := strings.ToLower(strings.TrimSuffix(strings.TrimSpace(p.DNSName), "."))
			if needle == host || needle == dns || needle == strings.Split(dns, ".")[0] {
				for _, a := range p.TailscaleIPs {
					if a.Is4() {
						ip = a
						found = true
						break
					}
				}
				if !found && len(p.TailscaleIPs) > 0 {
					ip = p.TailscaleIPs[0]
					found = true
				}
				if found {
					break
				}
			}
		}
		if !found {
			return PingPeerResponse{}, fmt.Errorf("未在当前 tailnet 中找到对端节点 %q", trimmed)
		}
	}

	probes, budget := 3, 7*time.Second
	if single {
		probes, budget = 1, 2*time.Second
	}
	return runMultiProbeDiscoPing(
		ctx,
		ip,
		probes,
		budget,
		200*time.Millisecond,
		func(pctx context.Context, target netip.Addr) (*ipnstate.PingResult, error) {
			return lc.Ping(pctx, target, tailcfg.PingDisco)
		},
	), nil
}

func pingResultFromTailcfg(ip netip.Addr, pr *ipnstate.PingResult) PingPeerResponse {
	rttMs := float64(int(pr.LatencySeconds*100000+0.5)) / 100.0
	connType := "unknown"
	var relay *string
	rawVia := ""
	if pr.IsLocalIP {
		connType = "direct"
		rttMs = 0
		rawVia = "local"
	} else if pr.PeerRelay != "" {
		connType = "peer_relay"
		relay = strPtrIfNonEmpty(pr.PeerRelay)
		rawVia = fmt.Sprintf("peer-relay(%s)", pr.PeerRelay)
	} else if pr.Endpoint != "" {
		connType = "direct"
		rawVia = pr.Endpoint
	} else if pr.DERPRegionCode != "" {
		connType = "derp"
		code := pr.DERPRegionCode
		relay = &code
		rawVia = fmt.Sprintf("DERP(%s)", code)
	}

	return PingPeerResponse{
		HostIP:         ip.String(),
		Reachable:      true,
		TailscaleRTTMs: &rttMs,
		ConnectionType: connType,
		Relay:          relay,
		RawOutput:      fmt.Sprintf("pong from %s via %s in %.2fms", ip, rawVia, rttMs),
	}
}

// runMultiProbeDiscoPing sends up to maxProbes Disco pings within totalBudget, returning
// immediately as soon as a direct path is established (matching `tailscale ping` so cold peers
// punch through NAT instead of stopping on the first DERP-relayed probe).
func runMultiProbeDiscoPing(
	ctx context.Context,
	ip netip.Addr,
	maxProbes int,
	totalBudget time.Duration,
	probeDelay time.Duration,
	pingFn func(context.Context, netip.Addr) (*ipnstate.PingResult, error),
) PingPeerResponse {
	if maxProbes <= 0 {
		maxProbes = 1
	}
	deadline := time.Now().Add(totalBudget)
	var bestReachable *PingPeerResponse
	var lastErrMsg string

	for attempt := 0; attempt < maxProbes; attempt++ {
		remaining := time.Until(deadline)
		if remaining <= 0 {
			break
		}
		perProbe := remaining
		if attempt < maxProbes-1 && perProbe > 3500*time.Millisecond {
			perProbe = 3500 * time.Millisecond
		}
		pctx, cancel := context.WithTimeout(ctx, perProbe)
		pr, perr := pingFn(pctx, ip)
		cancel()

		if perr != nil {
			lastErrMsg = perr.Error()
		} else if pr == nil {
			lastErrMsg = "empty ping result"
		} else if pr.Err != "" {
			lastErrMsg = pr.Err
		} else {
			res := pingResultFromTailcfg(ip, pr)
			if res.ConnectionType == "direct" {
				return res
			}
			if bestReachable == nil ||
				(res.TailscaleRTTMs != nil &&
					(bestReachable.TailscaleRTTMs == nil || *res.TailscaleRTTMs <= *bestReachable.TailscaleRTTMs)) {
				copied := res
				bestReachable = &copied
			}
		}

		if attempt+1 < maxProbes {
			remAfter := time.Until(deadline)
			if remAfter <= 0 {
				break
			}
			wait := probeDelay
			if wait > remAfter {
				wait = remAfter
			}
			if wait > 0 {
				select {
				case <-ctx.Done():
					if bestReachable != nil {
						return *bestReachable
					}
					msg := ctx.Err().Error()
					return PingPeerResponse{
						HostIP:         ip.String(),
						Reachable:      false,
						ConnectionType: "unknown",
						RawOutput:      msg,
						Error:          &msg,
					}
				case <-time.After(wait):
				}
			}
		}
	}

	if bestReachable != nil {
		return *bestReachable
	}
	if lastErrMsg == "" {
		lastErrMsg = "ping timed out"
	}
	return PingPeerResponse{
		HostIP:         ip.String(),
		Reachable:      false,
		ConnectionType: "unknown",
		RawOutput:      lastErrMsg,
		Error:          &lastErrMsg,
	}
}

func (d *NetDaemon) allocateLoopbackIPLocked(peerIP string) (string, error) {
	// Reserve 127.0.0.2 .. 127.0.0.250 (never use 127.0.0.1 where local core-host listens)
	for oct := byte(2); oct <= 250; oct++ {
		if _, used := d.usedLoopbackOct[oct]; !used {
			d.usedLoopbackOct[oct] = peerIP
			return fmt.Sprintf("127.0.0.%d", oct), nil
		}
	}
	return "", errors.New("本地回环隧道地址池已满")
}

func (d *NetDaemon) releaseLoopbackLocked(peerIP string) {
	for oct, p := range d.usedLoopbackOct {
		if p == peerIP {
			delete(d.usedLoopbackOct, oct)
		}
	}
}

var httpsPortTagRe = regexp.MustCompile(`<HttpsPort>\d+</HttpsPort>`)

func rewriteServerInfoHTTPSPort(localHTTPSPort int) func([]byte) []byte {
	replacement := []byte(fmt.Sprintf("<HttpsPort>%d</HttpsPort>", localHTTPSPort))
	return func(chunk []byte) []byte {
		if !bytes.Contains(chunk, []byte("<HttpsPort>")) {
			return chunk
		}
		return httpsPortTagRe.ReplaceAll(chunk, replacement)
	}
}

func rewriteRTSPServerPorts(videoPort, controlPort, audioPort int) func([]byte) []byte {
	return func(chunk []byte) []byte {
		if !bytes.Contains(chunk, []byte("server_port=")) {
			return chunk
		}
		out := bytes.ReplaceAll(chunk, []byte("server_port=47998"), []byte(fmt.Sprintf("server_port=%d", videoPort)))
		out = bytes.ReplaceAll(out, []byte("server_port=47999"), []byte(fmt.Sprintf("server_port=%d", controlPort)))
		out = bytes.ReplaceAll(out, []byte("server_port=48000"), []byte(fmt.Sprintf("server_port=%d", audioPort)))
		return out
	}
}

func (d *NetDaemon) OpenTunnel(peerIP string) (TunnelInfo, error) {
	trimmed := strings.TrimSpace(peerIP)
	if _, err := netip.ParseAddr(trimmed); err != nil {
		return TunnelInfo{}, fmt.Errorf("非法目标 IP %q: %w", peerIP, err)
	}

	d.mu.Lock()
	defer d.mu.Unlock()

	if existing, ok := d.tunnels[trimmed]; ok {
		return existing.info, nil
	}
	if d.tunEng != nil {
		// In Wintun OS-level TUN mode, Windows natively routes 100.64.0.0/10 — return direct peer address!
		return TunnelInfo{
			PeerIP:      trimmed,
			LocalBindIP: trimmed,
			HTTPPort:    47989,
			HTTPSPort:   47984,
			RTSPPort:    48010,
			VideoPort:   47998,
			ControlPort: 47999,
			AudioPort:   48000,
		}, nil
	}
	if d.srv == nil {
		return TunnelInfo{}, errors.New("内置 Tailscale 引擎未启动，请先登录")
	}

	// Bind on ephemeral 127.0.0.1:0 ports so client tunnels NEVER conflict with a local
	// PrismDeskService listening on 0.0.0.0:47989/47984/48010/47998~48000 (Windows SO_EXCLUSIVEADDRUSE).
	const bindIP = "127.0.0.1"
	tunCtx, cancel := context.WithCancel(context.Background())
	stats := &RelayStats{}

	var startedTCP []net.Listener
	var startedUDP []net.PacketConn
	cleanupOnErr := func() {
		cancel()
		for _, l := range startedTCP {
			_ = l.Close()
		}
		for _, p := range startedUDP {
			_ = p.Close()
		}
	}

	localTCPPorts := make([]int, len(DefaultTCPPorts))
	for i := range DefaultTCPPorts {
		ln, lerr := net.Listen("tcp4", bindIP+":0")
		if lerr != nil {
			cleanupOnErr()
			return TunnelInfo{}, fmt.Errorf("监听本地代理 TCP 失败: %w", lerr)
		}
		startedTCP = append(startedTCP, ln)
		localTCPPorts[i] = ln.Addr().(*net.TCPAddr).Port
	}

	localUDPPorts := make([]int, len(DefaultUDPPorts))
	for i := range DefaultUDPPorts {
		pc, perr := net.ListenPacket("udp4", bindIP+":0")
		if perr != nil {
			cleanupOnErr()
			return TunnelInfo{}, fmt.Errorf("监听本地代理 UDP 失败: %w", perr)
		}
		startedUDP = append(startedUDP, pc)
		localUDPPorts[i] = pc.LocalAddr().(*net.UDPAddr).Port
	}

	httpLocalPort := localTCPPorts[0]
	httpsLocalPort := localTCPPorts[1]
	rtspLocalPort := localTCPPorts[2]
	videoLocalPort := localUDPPorts[0]
	controlLocalPort := localUDPPorts[1]
	audioLocalPort := localUDPPorts[2]

	dialFn := d.srv.Dial
	for i, remotePort := range DefaultTCPPorts {
		ln := startedTCP[i]
		remote := net.JoinHostPort(trimmed, strconv.Itoa(remotePort))
		label := fmt.Sprintf("tunnel-tcp:%s:%d->%s", bindIP, localTCPPorts[i], remote)
		var xform func([]byte) []byte
		switch remotePort {
		case 47989:
			xform = rewriteServerInfoHTTPSPort(httpsLocalPort)
		case 48010:
			xform = rewriteRTSPServerPorts(videoLocalPort, controlLocalPort, audioLocalPort)
		}
		go func(l string, listener net.Listener, dst string, fn func([]byte) []byte) {
			_ = ServeTCPRelayWithTransform(tunCtx, l, listener, dst, dialFn, nil, stats, fn)
		}(label, ln, remote, xform)
	}
	for i, remotePort := range DefaultUDPPorts {
		pc := startedUDP[i]
		remote := net.JoinHostPort(trimmed, strconv.Itoa(remotePort))
		label := fmt.Sprintf("tunnel-udp:%s:%d->%s", bindIP, localUDPPorts[i], remote)
		go func(l string, pkt net.PacketConn, dst string) {
			_ = ServeUDPRelay(tunCtx, l, pkt, dst, dialFn, stats)
		}(label, pc, remote)
	}

	info := TunnelInfo{
		PeerIP:      trimmed,
		LocalBindIP: bindIP,
		HTTPPort:    httpLocalPort,
		HTTPSPort:   httpsLocalPort,
		RTSPPort:    rtspLocalPort,
		VideoPort:   videoLocalPort,
		ControlPort: controlLocalPort,
		AudioPort:   audioLocalPort,
	}
	d.tunnels[trimmed] = &activeClientTunnel{
		info:   info,
		cancel: cancel,
		stats:  stats,
	}
	log.Printf("[core-net] 已建立客户端动态隧道: %s (http=%d https=%d rtsp=%d udp=%d/%d/%d) <-> %s",
		bindIP, httpLocalPort, httpsLocalPort, rtspLocalPort, videoLocalPort, controlLocalPort, audioLocalPort, trimmed)
	return info, nil
}

func (d *NetDaemon) CloseTunnel(peerIP string) bool {
	trimmed := strings.TrimSpace(peerIP)
	d.mu.Lock()
	defer d.mu.Unlock()
	tun, ok := d.tunnels[trimmed]
	if !ok {
		return false
	}
	tun.cancel()
	delete(d.tunnels, trimmed)
	d.releaseLoopbackLocked(trimmed)
	log.Printf("[core-net] 已关闭客户端隧道: %s", trimmed)
	return true
}

func (d *NetDaemon) stopHostRelayLocked() {
	if d.hostRelayCancel != nil {
		d.hostRelayCancel()
		d.hostRelayCancel = nil
	}
	d.hostRelayActive = false
}

func normalizeHostRelayConfig(cfg HostRelayConfig) HostRelayConfig {
	if strings.TrimSpace(cfg.TargetHost) == "" {
		cfg.TargetHost = "127.0.0.1"
	}
	if cfg.HTTPPort <= 0 {
		cfg.HTTPPort = 47989
	}
	if cfg.HTTPSPort <= 0 {
		cfg.HTTPSPort = 47984
	}
	if cfg.RTSPPort <= 0 {
		cfg.RTSPPort = 48010
	}
	if cfg.VideoPort <= 0 {
		cfg.VideoPort = 47998
	}
	if cfg.ControlPort <= 0 {
		cfg.ControlPort = 47999
	}
	if cfg.AudioPort <= 0 {
		cfg.AudioPort = 48000
	}
	return cfg
}

func (d *NetDaemon) SetHostRelay(cfg HostRelayConfig) error {
	cfg = normalizeHostRelayConfig(cfg)

	d.mu.Lock()
	defer d.mu.Unlock()

	d.hostRelayWant = cfg
	if !cfg.Enabled {
		d.stopHostRelayLocked()
		return nil
	}
	if d.tunEng != nil {
		// In Wintun OS-level TUN mode, core-host on 0.0.0.0 is already directly reachable via Wintun.
		d.stopHostRelayLocked()
		return nil
	}
	if d.srv == nil {
		return nil // Will auto-activate once tsnet enters Running
	}
	ip4, _ := d.srv.TailscaleIPs()
	if !ip4.IsValid() {
		return nil // Will auto-activate once tsnet enters Running
	}
	if d.hostRelayActive {
		d.stopHostRelayLocked()
	}

	relayCtx, cancel := context.WithCancel(context.Background())
	tcpPairs := [][2]int{
		{47989, cfg.HTTPPort},
		{47984, cfg.HTTPSPort},
		{48010, cfg.RTSPPort},
	}
	udpPairs := [][2]int{
		{47998, cfg.VideoPort},
		{47999, cfg.ControlPort},
		{48000, cfg.AudioPort},
	}

	var tcpListeners []net.Listener
	var udpListeners []net.PacketConn
	cleanup := func() {
		cancel()
		for _, l := range tcpListeners {
			_ = l.Close()
		}
		for _, p := range udpListeners {
			_ = p.Close()
		}
	}

	for _, pair := range tcpPairs {
		ln, err := d.srv.Listen("tcp", fmt.Sprintf(":%d", pair[0]))
		if err != nil {
			cleanup()
			return fmt.Errorf("tsnet 监听宿主 TCP :%d 失败: %w", pair[0], err)
		}
		tcpListeners = append(tcpListeners, ln)
	}
	for _, pair := range udpPairs {
		addr := net.JoinHostPort(ip4.String(), strconv.Itoa(pair[0]))
		pc, err := d.srv.ListenPacket("udp4", addr)
		if err != nil {
			cleanup()
			return fmt.Errorf("tsnet 监听宿主 UDP %s 失败: %w", addr, err)
		}
		udpListeners = append(udpListeners, pc)
	}

	localDialer := &net.Dialer{Timeout: 5 * time.Second}
	for i, pair := range tcpPairs {
		ln := tcpListeners[i]
		dst := net.JoinHostPort(cfg.TargetHost, strconv.Itoa(pair[1]))
		label := fmt.Sprintf("host-tcp:%d->%s", pair[0], dst)
		go func(l string, listener net.Listener, target string) {
			_ = ServeTCPRelay(relayCtx, l, listener, target, localDialer.DialContext, d.peerTracker, d.hostRelayStats)
		}(label, ln, dst)
	}
	for i, pair := range udpPairs {
		pc := udpListeners[i]
		dst := net.JoinHostPort(cfg.TargetHost, strconv.Itoa(pair[1]))
		label := fmt.Sprintf("host-udp:%d->%s", pair[0], dst)
		go func(l string, pkt net.PacketConn, target string) {
			_ = ServeUDPRelay(relayCtx, l, pkt, target, localDialer.DialContext, d.hostRelayStats)
		}(label, pc, dst)
	}

	d.hostRelayCancel = cancel
	d.hostRelayActive = true
	log.Printf("[core-net] 宿主入站转发已激活: tsnet %s -> %s (TCP 47989/47984/48010, UDP 47998~48000)", ip4, cfg.TargetHost)
	return nil
}

// VerifySameOwnerRemote verifies that remoteAddr belongs to the exact same Tailscale user account
// (non-tagged, non-WireGuardOnly, non-ShareeNode).
func (d *NetDaemon) VerifySameOwnerRemote(ctx context.Context, remoteAddr string) WhoIsVerifiedResponse {
	d.mu.Lock()
	lc := d.lc
	d.mu.Unlock()
	if lc == nil {
		return WhoIsVerifiedResponse{Verified: false, Error: "内置 Tailscale 引擎未启动"}
	}

	qctx, cancel := context.WithTimeout(ctx, 3*time.Second)
	defer cancel()

	st, serr := lc.Status(qctx)
	if serr != nil || st == nil || st.BackendState != "Running" || st.Self == nil {
		return WhoIsVerifiedResponse{Verified: false, Error: "内置 Tailscale 节点未处于 Running 状态"}
	}
	selfUID := st.Self.UserID
	if selfUID <= 0 {
		return WhoIsVerifiedResponse{Verified: false, Error: "本机 Self.UserID 无效"}
	}
	tailnet := ""
	if st.CurrentTailnet != nil {
		tailnet = st.CurrentTailnet.Name
	}
	if tailnet == "" {
		tailnet = st.MagicDNSSuffix
	}

	who, werr := lc.WhoIs(qctx, remoteAddr)
	if werr != nil || who == nil || who.Node == nil {
		return WhoIsVerifiedResponse{Verified: false, Error: fmt.Sprintf("WhoIs(%s) 失败: %v", remoteAddr, werr)}
	}
	if who.Node.IsTagged() {
		return WhoIsVerifiedResponse{Verified: false, Error: "拒绝带标签节点 (Tags)"}
	}
	if who.Node.IsWireGuardOnly {
		return WhoIsVerifiedResponse{Verified: false, Error: "拒绝 WireGuardOnly 节点"}
	}
	if who.UserProfile == nil || who.UserProfile.ID <= 0 {
		return WhoIsVerifiedResponse{Verified: false, Error: "对端缺少有效 UserProfile"}
	}
	if who.UserProfile.ID != selfUID {
		return WhoIsVerifiedResponse{
			Verified: false,
			Error:    fmt.Sprintf("对端账号 UserID(%d) 与本机账号 UserID(%d) 不一致", who.UserProfile.ID, selfUID),
		}
	}

	hostOnly, _, splitErr := net.SplitHostPort(remoteAddr)
	if splitErr != nil {
		hostOnly = remoteAddr
	}
	if peerIP, perr := netip.ParseAddr(hostOnly); perr == nil {
		for _, p := range st.Peer {
			for _, a := range p.TailscaleIPs {
				if a == peerIP && p.ShareeNode {
					return WhoIsVerifiedResponse{Verified: false, Error: "拒绝外部共享节点 (ShareeNode)"}
				}
			}
		}
	}

	hostname := who.Node.ComputedName
	if hostname == "" {
		hostname = hostOnly
	}
	return WhoIsVerifiedResponse{
		Verified:    true,
		Hostname:    hostname,
		DNSName:     who.Node.Name,
		IP:          hostOnly,
		UserID:      int64(who.UserProfile.ID),
		LoginName:   who.UserProfile.LoginName,
		TailnetName: tailnet,
	}
}

func (d *NetDaemon) WhoIsLocalPort(ctx context.Context, localPort int) WhoIsVerifiedResponse {
	meta, ok := d.peerTracker.Lookup(localPort)
	if !ok {
		return WhoIsVerifiedResponse{
			Verified: false,
			Error:    fmt.Sprintf("本地端口 %d 不属于活跃的内置 tsnet 宿主转发连接", localPort),
		}
	}
	return d.VerifySameOwnerRemote(ctx, meta.RemoteAddr)
}
