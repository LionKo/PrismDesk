package main

import (
	"context"
	"flag"
	"fmt"
	"log"
	"net"
	"os"
	"os/signal"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"
)

const defaultBenchPort = 48050

func main() {
	log.SetFlags(log.Ltime | log.Lmicroseconds)

	if len(os.Args) < 2 {
		printUsage()
		os.Exit(2)
	}

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	var err error
	switch os.Args[1] {
	case "login":
		err = cmdLogin(ctx, os.Args[2:])
	case "serve":
		err = cmdServe(ctx, os.Args[2:])
	case "connect":
		err = cmdConnect(ctx, os.Args[2:])
	case "bench-server":
		err = cmdBenchServer(ctx, os.Args[2:])
	case "bench":
		err = cmdBench(ctx, os.Args[2:])
	case "-h", "--help", "help":
		printUsage()
		return
	default:
		fmt.Fprintf(os.Stderr, "未知子命令: %s\n\n", os.Args[1])
		printUsage()
		os.Exit(2)
	}

	if err != nil {
		log.Fatalf("[FATAL] %v", err)
	}
}

func printUsage() {
	fmt.Println(`PrismDesk Embedded Tailscale (tsnet) Relay & Streaming Benchmark PoC

用法:
  tsnet-relay <command> [flags]

子命令:
  login        演示内置 Tailscale OAuth 登录（免装外部客户端）并列出 tailnet 设备
  serve        被控端模式：启动内置 tsnet 节点，转发 GameStream TCP/UDP 端口到本机 PrismDeskService，并提供 UDP 压测回显端口
  connect      控制端模式：启动内置 tsnet 节点，在本机回环(默认 127.0.0.2)映射远端 GameStream 端口，供 PrismDesk/Moonlight 直连
  bench-server 启动纯原生 OS Socket UDP 压测回显服务（用于测系统 Tailscale Wintun 基线）
  bench        运行 RTP 风格高码率 UDP 串流压测（支持 local / direct / tsnet 三种模式）

示例:
  # 1. 免登录本地回环转发开销压测（25 / 50 / 80 Mbps）
  tsnet-relay bench --mode local --bitrates 25,50,80 --duration 4s

  # 2. 演示软件内 Tailscale 登录并查看设备
  tsnet-relay login --ephemeral

  # 3. 控制端一键建立内置 tsnet 隧道到远端主机（支持远端是系统 Tailscale 或本 PoC 的 serve）
  tsnet-relay connect --peer <远端IP或主机名> --bind 127.0.0.2

  # 4. 对比系统 Tailscale (direct) vs 内置 tsnet (tsnet) 实时串流 UDP 延迟/抖动/丢包
  tsnet-relay bench --mode tsnet --peer <远端IP或主机名> --bitrates 25,50,80 --compare-direct`)
}

func addCommonNodeFlags(fs *flag.FlagSet, role string) *NodeConfig {
	cfg := &NodeConfig{Role: role}
	fs.StringVar(&cfg.Hostname, "hostname", "", "内置 tsnet 节点名（默认自动生成 prismdesk-poc-<role>-<host>）")
	fs.StringVar(&cfg.StateDir, "state-dir", "", "状态持久化目录（默认 %LOCALAPPDATA%\\PrismDesk\\tsnet-poc\\<role>）")
	fs.StringVar(&cfg.AuthKey, "authkey", os.Getenv("TS_AUTHKEY"), "可选：Tailscale AuthKey（免交互登录）")
	fs.StringVar(&cfg.ControlURL, "control-url", "", "可选：自建 Headscale ControlURL")
	fs.BoolVar(&cfg.Ephemeral, "ephemeral", false, "是否注册为临时节点（退出后后台自动清理）")
	fs.BoolVar(&cfg.OpenBrowser, "open-browser", true, "需要登录时自动打开系统浏览器")
	fs.BoolVar(&cfg.Verbose, "verbose", false, "输出详细 tsnet 调试日志")
	return cfg
}

func cmdLogin(ctx context.Context, args []string) error {
	fs := flag.NewFlagSet("login", flag.ExitOnError)
	cfg := addCommonNodeFlags(fs, "login")
	keepAlive := fs.Bool("keep-alive", false, "登录成功后保持在线直到按 Ctrl+C")
	if err := fs.Parse(args); err != nil {
		return err
	}

	node, err := StartEmbeddedNode(ctx, *cfg)
	if err != nil {
		return err
	}
	defer node.Close()

	if err := node.PrintPeers(ctx); err != nil {
		return err
	}

	if *keepAlive {
		log.Printf("[login] 保持节点在线中，按 Ctrl+C 退出...")
		<-ctx.Done()
	}
	return nil
}

func cmdServe(ctx context.Context, args []string) error {
	fs := flag.NewFlagSet("serve", flag.ExitOnError)
	cfg := addCommonNodeFlags(fs, "host")
	targetHost := fs.String("target-host", "127.0.0.1", "本机 PrismDeskService 监听地址")
	requireSameOwner := fs.Bool("require-same-owner", false, "启用内置 WhoIs 校验，仅放行同一 Tailscale 账号设备")
	benchPort := fs.Int("bench-port", defaultBenchPort, "在 tsnet 上开放的 UDP RTP 压测回显端口（0 表示禁用）")
	directBenchPort := fs.Int("direct-bench-port", 0, "可选：同时在本机 OS Socket 监听的 UDP 压测端口（用于与 Wintun 基线对比）")
	if err := fs.Parse(args); err != nil {
		return err
	}

	node, err := StartEmbeddedNode(ctx, *cfg)
	if err != nil {
		return err
	}
	defer node.Close()

	_ = node.PrintPeers(ctx)

	if !node.SelfIP4.IsValid() {
		return fmt.Errorf("未获取到有效 Tailscale IPv4 地址")
	}

	var authFn PeerAuthorizer
	if *requireSameOwner {
		authFn = node.VerifySameOwner
		log.Printf("[serve] 已启用内置同账号 WhoIs 访问控制 (self=%s / uid=%d)", node.SelfLogin, node.SelfUserID)
	}

	stats := &RelayStats{}
	localDialer := &net.Dialer{Timeout: 5 * time.Second}
	var wg sync.WaitGroup

	// Forward GameStream TCP ports: tsnet -> local core-host
	for _, port := range DefaultTCPPorts {
		ln, lerr := node.Server.Listen("tcp", fmt.Sprintf(":%d", port))
		if lerr != nil {
			return fmt.Errorf("tsnet listen tcp :%d: %w", port, lerr)
		}
		target := net.JoinHostPort(*targetHost, strconv.Itoa(port))
		label := fmt.Sprintf("host-tcp:%d", port)
		wg.Add(1)
		go func(lbl string, listener net.Listener, dst string) {
			defer wg.Done()
			_ = ServeTCPRelay(ctx, lbl, listener, dst, localDialer.DialContext, authFn, stats)
		}(label, ln, target)
	}

	// Forward GameStream UDP ports: tsnet ListenPacket (requires explicit Tailscale IP) -> local core-host
	for _, port := range DefaultUDPPorts {
		listenAddr := net.JoinHostPort(node.SelfIP4.String(), strconv.Itoa(port))
		pc, perr := node.Server.ListenPacket("udp4", listenAddr)
		if perr != nil {
			return fmt.Errorf("tsnet listen udp4 %s: %w", listenAddr, perr)
		}
		target := net.JoinHostPort(*targetHost, strconv.Itoa(port))
		label := fmt.Sprintf("host-udp:%d", port)
		wg.Add(1)
		go func(lbl string, pktConn net.PacketConn, dst string) {
			defer wg.Done()
			_ = ServeUDPRelay(ctx, lbl, pktConn, dst, localDialer.DialContext, authFn, stats)
		}(label, pc, target)
	}

	// Optional UDP echo server on tsnet for RTP-style benchmark
	if *benchPort > 0 {
		benchAddr := net.JoinHostPort(node.SelfIP4.String(), strconv.Itoa(*benchPort))
		pc, perr := node.Server.ListenPacket("udp4", benchAddr)
		if perr != nil {
			return fmt.Errorf("tsnet listen bench udp4 %s: %w", benchAddr, perr)
		}
		wg.Add(1)
		go func() {
			defer wg.Done()
			_ = ServeUDPEchoServer(ctx, pc)
		}()
		log.Printf("[serve] UDP 压测回显端口已就绪: tsnet %s", benchAddr)
	}

	if *directBenchPort > 0 {
		directAddr := fmt.Sprintf("0.0.0.0:%d", *directBenchPort)
		pc, perr := net.ListenPacket("udp4", directAddr)
		if perr != nil {
			return fmt.Errorf("os listen bench udp4 %s: %w", directAddr, perr)
		}
		wg.Add(1)
		go func() {
			defer wg.Done()
			_ = ServeUDPEchoServer(ctx, pc)
		}()
		log.Printf("[serve] 原生 OS UDP 压测基线端口已就绪: %s", directAddr)
	}

	log.Printf("[serve] 内置宿主转发已就绪！目标本机=%s | TCP=%s | UDP=%s | 远端请连 %s",
		*targetHost, formatPorts(DefaultTCPPorts), formatPorts(DefaultUDPPorts), node.SelfIP4)

	go stats.StartTelemetryLoop(ctx, 2*time.Second, func(s StatsSnapshot) {
		if s.TCPConnsActive > 0 || s.UDPSessions > 0 || s.UpMbps > 0.01 || s.DownMbps > 0.01 {
			log.Printf("[telemetry] tcp_active=%d udp_sess=%d | up=%.2f Mbps (%.0f pps) | down=%.2f Mbps (%.0f pps) | errs=%d",
				s.TCPConnsActive, s.UDPSessions, s.UpMbps, s.UpPPS, s.DownMbps, s.DownPPS, s.Errors)
		}
	})

	<-ctx.Done()
	log.Printf("[serve] 正在关闭...")
	wg.Wait()
	return nil
}

func cmdConnect(ctx context.Context, args []string) error {
	fs := flag.NewFlagSet("connect", flag.ExitOnError)
	cfg := addCommonNodeFlags(fs, "client")
	peerTarget := fs.String("peer", "", "目标远端 Tailscale IP 或主机名（必填）")
	bindIP := fs.String("bind", "127.0.0.2", "本机回环监听地址（供 PrismDesk/Moonlight 连接）")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if strings.TrimSpace(*peerTarget) == "" {
		return fmt.Errorf("请指定 --peer <远端Tailscale IP或主机名>")
	}

	node, err := StartEmbeddedNode(ctx, *cfg)
	if err != nil {
		return err
	}
	defer node.Close()

	peerIP, peerName, err := node.ResolvePeerIP(ctx, *peerTarget)
	if err != nil {
		_ = node.PrintPeers(ctx)
		return err
	}
	log.Printf("[connect] 目标对端解析成功: %s (%s)", peerName, peerIP)

	if pr, perr := node.PingPeer(ctx, peerIP); perr == nil && pr != nil {
		path := "Direct(" + pr.Endpoint + ")"
		if pr.Endpoint == "" && pr.DERPRegionCode != "" {
			path = "DERP(" + pr.DERPRegionCode + ")"
		}
		log.Printf("[connect] tsnet Ping -> %s | path=%s | rtt=%.2f ms",
			peerIP, path, pr.LatencySeconds*1000.0)
	}

	stats := &RelayStats{}
	var wg sync.WaitGroup

	// Expose local loopback TCP ports -> tunnel via tsnet.Server.Dial
	for _, port := range DefaultTCPPorts {
		listenAddr := net.JoinHostPort(*bindIP, strconv.Itoa(port))
		ln, lerr := net.Listen("tcp4", listenAddr)
		if lerr != nil {
			return fmt.Errorf("local listen tcp4 %s: %w", listenAddr, lerr)
		}
		remote := net.JoinHostPort(peerIP.String(), strconv.Itoa(port))
		label := fmt.Sprintf("client-tcp:%d", port)
		wg.Add(1)
		go func(lbl string, listener net.Listener, dst string) {
			defer wg.Done()
			_ = ServeTCPRelay(ctx, lbl, listener, dst, node.Server.Dial, nil, stats)
		}(label, ln, remote)
	}

	// Expose local loopback UDP ports -> tunnel via tsnet.Server.Dial("udp", ...)
	for _, port := range DefaultUDPPorts {
		listenAddr := net.JoinHostPort(*bindIP, strconv.Itoa(port))
		pc, perr := net.ListenPacket("udp4", listenAddr)
		if perr != nil {
			return fmt.Errorf("local listen udp4 %s: %w", listenAddr, perr)
		}
		remote := net.JoinHostPort(peerIP.String(), strconv.Itoa(port))
		label := fmt.Sprintf("client-udp:%d", port)
		wg.Add(1)
		go func(lbl string, pktConn net.PacketConn, dst string) {
			defer wg.Done()
			_ = ServeUDPRelay(ctx, lbl, pktConn, dst, node.Server.Dial, nil, stats)
		}(label, pc, remote)
	}

	fmt.Printf("\n============================================================\n")
	fmt.Printf("[PrismDesk 内置 tsnet 隧道已建立]\n")
	fmt.Printf("  本地代理入口: %s  (TCP %v / UDP %v)\n", *bindIP, DefaultTCPPorts, DefaultUDPPorts)
	fmt.Printf("  远端目标节点: %s (%s)\n", peerName, peerIP)
	fmt.Printf("  实测方法: 在 PrismDesk / Moonlight 中直接连接 %s 即可开始串流！\n", *bindIP)
	fmt.Printf("============================================================\n\n")

	go stats.StartTelemetryLoop(ctx, 2*time.Second, func(s StatsSnapshot) {
		if s.TCPConnsActive > 0 || s.UDPSessions > 0 || s.UpMbps > 0.01 || s.DownMbps > 0.01 {
			log.Printf("[telemetry] tcp_active=%d udp_sess=%d | up=%.2f Mbps (%.0f pps) | down=%.2f Mbps (%.0f pps) | errs=%d",
				s.TCPConnsActive, s.UDPSessions, s.UpMbps, s.UpPPS, s.DownMbps, s.DownPPS, s.Errors)
		}
	})

	<-ctx.Done()
	log.Printf("[connect] 正在断开隧道...")
	wg.Wait()
	return nil
}

func cmdBenchServer(ctx context.Context, args []string) error {
	fs := flag.NewFlagSet("bench-server", flag.ExitOnError)
	listen := fs.String("listen", fmt.Sprintf("0.0.0.0:%d", defaultBenchPort), "UDP 压测回显监听地址")
	if err := fs.Parse(args); err != nil {
		return err
	}
	pc, err := net.ListenPacket("udp4", *listen)
	if err != nil {
		return err
	}
	log.Printf("[bench-server] 原生 UDP RTP 回显服务监听于 %s（按 Ctrl+C 停止）", pc.LocalAddr())
	return ServeUDPEchoServer(ctx, pc)
}

func parseBitrates(raw string) ([]float64, error) {
	parts := strings.Split(raw, ",")
	out := make([]float64, 0, len(parts))
	for _, p := range parts {
		p = strings.TrimSpace(p)
		if p == "" {
			continue
		}
		v, err := strconv.ParseFloat(p, 64)
		if err != nil || v <= 0 {
			return nil, fmt.Errorf("无效码率值 %q", p)
		}
		out = append(out, v)
	}
	if len(out) == 0 {
		return []float64{25, 50, 80}, nil
	}
	return out, nil
}

func cmdBench(ctx context.Context, args []string) error {
	fs := flag.NewFlagSet("bench", flag.ExitOnError)
	cfg := addCommonNodeFlags(fs, "bench")
	mode := fs.String("mode", "local", "压测模式: local (免登录本机转发开销) | direct (原生OS/Wintun直连) | tsnet (内置tsnet隧道)")
	target := fs.String("target", "", "direct 模式目标 host:port（例如 100.64.x.y:48050）")
	peer := fs.String("peer", "", "tsnet 模式目标远端 IP 或主机名")
	benchPort := fs.Int("bench-port", defaultBenchPort, "tsnet/compare-direct 使用的 UDP 压测端口")
	compareDirect := fs.Bool("compare-direct", false, "tsnet 模式下同时运行本机 OS Socket (系统 Tailscale Wintun) 基线对比")
	bitratesRaw := fs.String("bitrates", "25,50,80", "逗号分隔的测试码率(Mbps)")
	packetSize := fs.Int("packet-size", 1024, "UDP 负载字节数（默认 1024B，对齐 PrismDesk/Moonlight RTP）")
	duration := fs.Duration("duration", 4*time.Second, "每个码率档位持续压测时长")
	if err := fs.Parse(args); err != nil {
		return err
	}

	bitrates, err := parseBitrates(*bitratesRaw)
	if err != nil {
		return err
	}

	switch *mode {
	case "local":
		return runLocalOverheadBench(ctx, bitrates, *packetSize, *duration)
	case "direct":
		if strings.TrimSpace(*target) == "" {
			return fmt.Errorf("direct 模式需要指定 --target <ip:port>")
		}
		fmt.Printf("\n=== Direct OS Socket / Wintun Baseline (%s) ===\n", *target)
		for _, mbps := range bitrates {
			res, rerr := RunUDPStreamBench(ctx, BenchConfig{
				TargetAddr: *target,
				Mbps:       mbps,
				PacketSize: *packetSize,
				Duration:   *duration,
			})
			if rerr != nil {
				return rerr
			}
			fmt.Println("  ", res)
		}
		return nil
	case "tsnet":
		if strings.TrimSpace(*peer) == "" {
			return fmt.Errorf("tsnet 模式需要指定 --peer <远端IP或主机名>")
		}
		node, nerr := StartEmbeddedNode(ctx, *cfg)
		if nerr != nil {
			return nerr
		}
		defer node.Close()

		peerIP, peerName, rerr := node.ResolvePeerIP(ctx, *peer)
		if rerr != nil {
			_ = node.PrintPeers(ctx)
			return rerr
		}
		remoteAddr := net.JoinHostPort(peerIP.String(), strconv.Itoa(*benchPort))

		if pr, perr := node.PingPeer(ctx, peerIP); perr == nil && pr != nil {
			path := "Direct(" + pr.Endpoint + ")"
			if pr.Endpoint == "" && pr.DERPRegionCode != "" {
				path = "DERP(" + pr.DERPRegionCode + ")"
			}
			log.Printf("[bench] tsnet Ping %s (%s) -> path=%s rtt=%.2f ms",
				peerName, peerIP, path, pr.LatencySeconds*1000.0)
		}

		// Start local loopback client proxy forwarding to tsnet so we test BOTH raw tsnet.Dial AND full loopback->tsnet proxy
		proxyPC, perr := net.ListenPacket("udp4", "127.0.0.1:0")
		if perr != nil {
			return perr
		}
		proxyCtx, cancelProxy := context.WithCancel(ctx)
		defer cancelProxy()
		proxyStats := &RelayStats{}
		go func() {
			_ = ServeUDPRelay(proxyCtx, "bench-proxy", proxyPC, remoteAddr, node.Server.Dial, nil, proxyStats)
		}()

		fmt.Printf("\n=== Embedded tsnet vs Proxy Streaming Benchmark (peer=%s / %s) ===\n", peerName, remoteAddr)
		for _, mbps := range bitrates {
			if *compareDirect {
				directRes, derr := RunUDPStreamBench(ctx, BenchConfig{
					TargetAddr: remoteAddr,
					Mbps:       mbps,
					PacketSize: *packetSize,
					Duration:   *duration,
				})
				if derr != nil {
					log.Printf("  [OS/Wintun %.0f Mbps] 跳过/失败: %v", mbps, derr)
				} else {
					fmt.Printf("  [OS/Wintun     ] %s\n", directRes)
				}
			}

			rawRes, rawErr := RunUDPStreamBench(ctx, BenchConfig{
				TargetAddr: remoteAddr,
				Mbps:       mbps,
				PacketSize: *packetSize,
				Duration:   *duration,
				DialFn:     node.Server.Dial,
			})
			if rawErr != nil {
				return rawErr
			}
			fmt.Printf("  [tsnet.Dial    ] %s\n", rawRes)

			proxyRes, proxyErr := RunUDPStreamBench(ctx, BenchConfig{
				TargetAddr: proxyPC.LocalAddr().String(),
				Mbps:       mbps,
				PacketSize: *packetSize,
				Duration:   *duration,
			})
			if proxyErr != nil {
				return proxyErr
			}
			fmt.Printf("  [loopback+tsnet] %s\n\n", proxyRes)
		}
		return nil
	default:
		return fmt.Errorf("不支持的压测模式 %q（可选 local | direct | tsnet）", *mode)
	}
}

func runLocalOverheadBench(ctx context.Context, bitrates []float64, packetSize int, duration time.Duration) error {
	benchCtx, cancel := context.WithCancel(ctx)
	defer cancel()

	echoPC, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		return err
	}
	go func() { _ = ServeUDPEchoServer(benchCtx, echoPC) }()

	// 1-hop relay (simulates client-side or host-side local loopback proxy)
	hop1PC, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		return err
	}
	// 2-hop relay (simulates BOTH client-side and host-side local loopback proxies)
	hop2PC, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		return err
	}

	d := &net.Dialer{Timeout: 2 * time.Second}
	stats1 := &RelayStats{}
	stats2 := &RelayStats{}
	go func() {
		_ = ServeUDPRelay(benchCtx, "hop1", hop1PC, echoPC.LocalAddr().String(), d.DialContext, nil, stats1)
	}()
	go func() {
		_ = ServeUDPRelay(benchCtx, "hop2", hop2PC, hop1PC.LocalAddr().String(), d.DialContext, nil, stats2)
	}()

	fmt.Printf("\n=== 本地回环 UDP 转发纯开销压测 (pkt=%dB, duration=%s) ===\n", packetSize, duration)
	for _, mbps := range bitrates {
		fmt.Printf("\n--- 码率档位: %.0f Mbps (~%.0f pps) ---\n", mbps, (mbps*1_000_000/8)/float64(packetSize))

		rDirect, err := RunUDPStreamBench(ctx, BenchConfig{
			TargetAddr: echoPC.LocalAddr().String(),
			Mbps:       mbps,
			PacketSize: packetSize,
			Duration:   duration,
		})
		if err != nil {
			return err
		}
		fmt.Printf("  [Direct Baseline] %s\n", rDirect)

		rHop1, err := RunUDPStreamBench(ctx, BenchConfig{
			TargetAddr: hop1PC.LocalAddr().String(),
			Mbps:       mbps,
			PacketSize: packetSize,
			Duration:   duration,
		})
		if err != nil {
			return err
		}
		fmt.Printf("  [1-Hop Proxy    ] %s\n", rHop1)

		rHop2, err := RunUDPStreamBench(ctx, BenchConfig{
			TargetAddr: hop2PC.LocalAddr().String(),
			Mbps:       mbps,
			PacketSize: packetSize,
			Duration:   duration,
		})
		if err != nil {
			return err
		}
		fmt.Printf("  [2-Hop Proxy    ] %s\n", rHop2)
		fmt.Printf("  [Delta 2-Hop vs Direct] p50 +%.3f ms | p99 +%.3f ms | jitter +%.3f ms | loss %.3f%%\n",
			rHop2.RTTP50Ms-rDirect.RTTP50Ms,
			rHop2.RTTP99Ms-rDirect.RTTP99Ms,
			rHop2.JitterMs-rDirect.JitterMs,
			rHop2.LossPercent)
	}
	return nil
}
