package main

import (
	"context"
	"fmt"
	"net/http"
	"net/netip"
	"os"
	"path/filepath"
	"runtime"
	"sync"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/control/controlclient"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnauth"
	"tailscale.com/ipn/ipnlocal"
	"tailscale.com/ipn/localapi"
	"tailscale.com/ipn/store"
	"tailscale.com/net/dns"
	"tailscale.com/net/memnet"
	"tailscale.com/net/netmon"
	"tailscale.com/net/tsdial"
	"tailscale.com/net/tstun"
	"tailscale.com/tsd"
	"tailscale.com/types/logger"
	"tailscale.com/types/logid"
	"tailscale.com/wgengine"
	"tailscale.com/wgengine/netstack"
	"tailscale.com/wgengine/router"
	_ "tailscale.com/wgengine/router/osrouter"
)

const DefaultWintunAdapterName = "PrismDesk"

// WintunEngine runs a real OS-level Tailscale engine backed by a Wintun virtual adapter,
// OS routing table (100.64.0.0/10 & fd7a:115c:a1e0::/48), and Windows NRPT MagicDNS.
// Once logged in, ALL Windows applications (Explorer SMB \\100.x.y.z, browsers, SSH,
// NAS WebUIs, and PrismDesk streaming) reach tailnet peers natively with zero proxy overhead.
type WintunEngine struct {
	adapterName string
	sys         *tsd.System
	netMon      *netmon.Monitor
	dialer      *tsdial.Dialer
	router      router.Router
	dnsCfg      dns.OSConfigurator
	eng         wgengine.Engine
	ns          *netstack.Impl
	lb          *ipnlocal.LocalBackend
	lal         *memnet.Listener
	apiServer   *http.Server
	localClient *local.Client
	closeOnce   sync.Once
}

type WintunEngineConfig struct {
	Hostname    string
	StateDir    string
	ControlURL  string
	AuthKey     string
	AdapterName string
	Logf        logger.Logf
}

func wintunLocalBackendLoginFlags() controlclient.LoginFlags {
	// LocalBackendStartKeyOSNeutral ensures Windows profileManager loads
	// ipn.CurrentProfileStateKey ("_current-profile") on restart/upgrade —
	// matching tsnet.Server (tailscale/tailscale#6973) and recovering existing
	// credentials seamlessly across version updates and reboots.
	return controlclient.LoginDefault | controlclient.LocalBackendStartKeyOSNeutral
}

func buildWintunInitialPrefs(cfg WintunEngineConfig) *ipn.Prefs {
	prefs := ipn.NewPrefs()
	prefs.Hostname = cfg.Hostname
	prefs.WantRunning = true
	prefs.ForceDaemon = true
	prefs.ControlURL = cfg.ControlURL
	prefs.CorpDNS = true
	prefs.RouteAll = true
	return prefs
}

func wintunHandleSubnetsInNetstack() bool {
	switch runtime.GOOS {
	case "windows", "darwin", "openbsd", "solaris", "illumos", "freebsd":
		return true
	default:
		return false
	}
}

// attachWintunNetstack wires gVisor netstack into the OS-level TUN wrapper,
// matching upstream tailscaled (cmd/tailscaled/netstack.go).
//
// ProcessLocalIPs remains false so peer and host application traffic keeps
// using the native Wintun kernel stack, while netstack intercepts Tailscale
// service IP traffic (100.100.100.100:53 and fd7a:115c:a1e0::53:53) to serve
// UDP/TCP MagicDNS queries via sys.DNSManager instead of blackholing them.
func attachWintunNetstack(logf logger.Logf, sys *tsd.System) (*netstack.Impl, error) {
	ns, err := netstack.Create(
		logf,
		sys.Tun.Get(),
		sys.Engine.Get(),
		sys.MagicSock.Get(),
		sys.Dialer.Get(),
		sys.DNSManager.Get(),
		sys.ProxyMapper(),
	)
	if err != nil {
		return nil, err
	}
	ns.SetMetricsRegistry(sys.UserMetricsRegistry())
	sys.Set(ns)
	ns.ProcessLocalIPs = false
	subnetsInNetstack := wintunHandleSubnetsInNetstack()
	ns.ProcessSubnets = subnetsInNetstack
	sys.NetstackRouter.Set(subnetsInNetstack)
	return ns, nil
}

func StartWintunEngine(cfg WintunEngineConfig) (*WintunEngine, error) {
	capable, blockedReason, _ := CheckTunPrerequisites()
	if !capable {
		return nil, fmt.Errorf("%s", blockedReason)
	}

	adapterName := cfg.AdapterName
	if adapterName == "" {
		adapterName = DefaultWintunAdapterName
	}
	logf := cfg.Logf
	if logf == nil {
		logf = func(string, ...any) {}
	}
	if err := os.MkdirAll(cfg.StateDir, 0o700); err != nil {
		return nil, fmt.Errorf("创建 Wintun 状态目录失败: %w", err)
	}

	sys := tsd.NewSystem()
	netMon, err := netmon.New(sys.Bus.Get(), logf)
	if err != nil {
		sys.Bus.Get().Close()
		return nil, fmt.Errorf("netmon.New: %w", err)
	}
	sys.Set(netMon)

	dialer := tsdial.NewDialer(netMon)
	dialer.Logf = logf
	dialer.SetBus(sys.Bus.Get())
	sys.Set(dialer)

	dev, devName, err := tstun.New(logf, adapterName)
	if err != nil {
		dialer.Close()
		netMon.Close()
		sys.Bus.Get().Close()
		return nil, fmt.Errorf("创建 Wintun 虚拟网卡 %q 失败: %w", adapterName, err)
	}
	dialer.SetTUNName(devName)

	r, err := router.New(logf, dev, netMon, sys.HealthTracker.Get(), sys.Bus.Get())
	if err != nil {
		_ = dev.Close()
		dialer.Close()
		netMon.Close()
		sys.Bus.Get().Close()
		return nil, fmt.Errorf("初始化 Windows 路由管理器失败: %w", err)
	}
	sys.Set(r)

	dnsCfg, err := dns.NewOSConfigurator(
		logf,
		sys.HealthTracker.Get(),
		sys.Bus.Get(),
		sys.PolicyClientOrDefault(),
		sys.ControlKnobs(),
		devName,
	)
	if err != nil {
		_ = r.Close()
		_ = dev.Close()
		dialer.Close()
		netMon.Close()
		sys.Bus.Get().Close()
		return nil, fmt.Errorf("初始化 Windows MagicDNS 失败: %w", err)
	}

	eng, err := wgengine.NewUserspaceEngine(logf, wgengine.Config{
		Tun:           dev,
		Router:        r,
		DNS:           dnsCfg,
		NetMon:        netMon,
		Dialer:        dialer,
		HealthTracker: sys.HealthTracker.Get(),
		ControlKnobs:  sys.ControlKnobs(),
		ExtraRootCAs:  sys.ExtraRootCAs,
		Metrics:       sys.UserMetricsRegistry(),
		EventBus:      sys.Bus.Get(),
		SetSubsystem:  sys.Set,
	})
	if err != nil {
		_ = dnsCfg.Close()
		_ = r.Close()
		_ = dev.Close()
		dialer.Close()
		netMon.Close()
		sys.Bus.Get().Close()
		return nil, fmt.Errorf("初始化 WireGuard 引擎失败: %w", err)
	}
	sys.Set(eng)
	sys.HealthTracker.Get().SetMetricsRegistry(sys.UserMetricsRegistry())

	ns, err := attachWintunNetstack(logf, sys)
	if err != nil {
		eng.Close()
		_ = dnsCfg.Close()
		_ = r.Close()
		dialer.Close()
		netMon.Close()
		sys.Bus.Get().Close()
		return nil, fmt.Errorf("初始化 MagicDNS netstack 失败: %w", err)
	}

	statePath := filepath.Join(cfg.StateDir, "tailscaled.state")
	st, err := store.New(logf, statePath)
	if err != nil {
		_ = ns.Close()
		eng.Close()
		_ = dnsCfg.Close()
		_ = r.Close()
		dialer.Close()
		netMon.Close()
		sys.Bus.Get().Close()
		return nil, fmt.Errorf("加载节点状态 %s 失败: %w", statePath, err)
	}
	sys.Set(st)

	if w, ok := sys.Tun.GetOK(); ok {
		w.Start()
	}

	var logID logid.PublicID
	lb, err := ipnlocal.NewLocalBackend(logf, logID, sys, wintunLocalBackendLoginFlags())
	if err != nil {
		_ = ns.Close()
		eng.Close()
		_ = dnsCfg.Close()
		_ = r.Close()
		dialer.Close()
		netMon.Close()
		sys.Bus.Get().Close()
		return nil, fmt.Errorf("ipnlocal.NewLocalBackend: %w", err)
	}
	lb.SetVarRoot(cfg.StateDir)

	if err := ns.Start(lb); err != nil {
		_ = ns.Close()
		lb.Shutdown()
		eng.Close()
		_ = dnsCfg.Close()
		_ = r.Close()
		dialer.Close()
		netMon.Close()
		sys.Bus.Get().Close()
		return nil, fmt.Errorf("启动 MagicDNS netstack 失败: %w", err)
	}

	prefs := buildWintunInitialPrefs(cfg)

	if err := lb.Start(ipn.Options{
		UpdatePrefs: prefs,
		AuthKey:     cfg.AuthKey,
	}); err != nil {
		_ = ns.Close()
		lb.Shutdown()
		eng.Close()
		_ = dnsCfg.Close()
		_ = r.Close()
		dialer.Close()
		netMon.Close()
		sys.Bus.Get().Close()
		return nil, fmt.Errorf("启动 LocalBackend 失败: %w", err)
	}

	// Expose LocalAPI strictly over an in-process memory listener (zero network ports exposed).
	lah := localapi.NewHandler(localapi.HandlerConfig{
		Actor:    ipnauth.Self,
		Backend:  lb,
		Logf:     logf,
		LogID:    logID,
		EventBus: sys.Bus.Get(),
	})
	lah.PermitRead = true
	lah.PermitWrite = true

	lal := memnet.Listen("local-tailscaled.sock:80")
	apiSrv := &http.Server{Handler: lah}
	go func() {
		if serr := apiSrv.Serve(lal); serr != nil && serr != http.ErrServerClosed {
			logf("wintun localapi serve error: %v", serr)
		}
	}()

	lc := &local.Client{Dial: lal.Dial}

	return &WintunEngine{
		adapterName: adapterName,
		sys:         sys,
		netMon:      netMon,
		dialer:      dialer,
		router:      r,
		dnsCfg:      dnsCfg,
		eng:         eng,
		ns:          ns,
		lb:          lb,
		lal:         lal,
		apiServer:   apiSrv,
		localClient: lc,
	}, nil
}

func (w *WintunEngine) LocalClient() *local.Client {
	if w == nil {
		return nil
	}
	return w.localClient
}

func (w *WintunEngine) AdapterName() string {
	if w == nil {
		return ""
	}
	return w.adapterName
}

func (w *WintunEngine) TailscaleIPs() (ip4, ip6 netip.Addr) {
	if w == nil || w.lb == nil {
		return
	}
	nm := w.lb.NetMapNoPeers()
	if nm == nil {
		return
	}
	for _, pfx := range nm.GetAddresses().All() {
		ip := pfx.Addr()
		if ip.Is4() {
			ip4 = ip
		} else if ip.Is6() {
			ip6 = ip
		}
	}
	return ip4, ip6
}

// Close tears down the LocalBackend, WireGuard engine, OS routes, NRPT DNS rules,
// and Wintun adapter cleanly so zero ghost interfaces or routes remain.
func (w *WintunEngine) Close() error {
	if w == nil {
		return nil
	}
	w.closeOnce.Do(func() {
		ctx, cancel := context.WithTimeout(context.Background(), 4*time.Second)
		defer cancel()
		if w.apiServer != nil {
			_ = w.apiServer.Shutdown(ctx)
		}
		if w.lal != nil {
			_ = w.lal.Close()
		}
		if w.ns != nil {
			_ = w.ns.Close()
		}
		if w.lb != nil {
			w.lb.Shutdown()
		}
		if w.eng != nil {
			w.eng.Close()
		}
		if w.router != nil {
			_ = w.router.Close()
		}
		if w.dnsCfg != nil {
			_ = w.dnsCfg.Close()
		}
		if w.netMon != nil {
			_ = w.netMon.Close()
		}
		if w.dialer != nil {
			_ = w.dialer.Close()
		}
		if w.sys != nil {
			if bus, ok := w.sys.Bus.GetOK(); ok && bus != nil {
				bus.Close()
			}
		}
	})
	return nil
}
