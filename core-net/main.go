package main

import (
	"context"
	"flag"
	"log"
	"os"
	"os/signal"
	"path/filepath"
	"syscall"
)

// A supervised --tun process must never advertise a healthy pipe without an
// engine. Userspace mode can still accept interactive login after a failure.
func autostartEngine(tunMode bool, start func() error) error {
	if err := start(); err != nil {
		if tunMode {
			return err
		}
		log.Printf("[core-net] autostart skipped: %v", err)
	}
	return nil
}

func main() {
	log.SetFlags(log.Ltime | log.Lmicroseconds)

	pipePath := flag.String("pipe", DefaultNetPipeName, "ACL-protected local IPC Named Pipe path")
	stateDir := flag.String("state-dir", "", "Persistent tsnet state root directory")
	hostname := flag.String("hostname", "", "Embedded Tailscale hostname override")
	controlURL := flag.String("control-url", "", "Optional Headscale ControlURL")
	autoStart := flag.Bool("autostart", false, "Start embedded engine immediately if persisted state exists")
	tunMode := flag.Bool("tun", false, "Run in OS-level Wintun virtual adapter mode (requires Administrator / LocalSystem and no running official Tailscale)")
	hostRelay := flag.Bool("host-relay", false, "Enable host inbound relay automatically once running (userspace mode)")
	verbose := flag.Bool("verbose", false, "Verbose internal logging")
	flag.Parse()

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	daemon := NewNetDaemon(*stateDir, *hostname, *verbose, stop)
	defer daemon.Close()

	if *tunMode {
		daemon.SetTunDesired(true)
	}
	if *hostRelay {
		_ = daemon.SetHostRelay(HostRelayConfig{Enabled: true})
	}

	// Only auto-boot on startup if requested and persisted state already exists (or --tun requested).
	if *autoStart {
		targetState := filepath.Join(daemon.stateDirForControlURL(*controlURL), "tailscaled.state")
		_, statErr := os.Stat(targetState)
		if statErr == nil || *tunMode {
			if err := autostartEngine(*tunMode, func() error {
				return daemon.EnsureStarted(*controlURL, "", *hostname)
			}); err != nil {
				log.Printf("[core-net] Wintun autostart failed: %v", err)
				return
			}
		}
	}

	ln, err := listenControlPipe(*pipePath)
	if err != nil {
		log.Fatalf("[core-net] listen IPC pipe %s failed: %v", *pipePath, err)
	}
	log.Printf("[core-net] PrismDesk embedded network daemon listening on %s", *pipePath)

	if err := ServeIpcListener(ctx, ln, daemon); err != nil {
		log.Fatalf("[core-net] IPC server error: %v", err)
	}
	log.Printf("[core-net] shutdown complete")
}
