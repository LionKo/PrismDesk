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

func main() {
	log.SetFlags(log.Ltime | log.Lmicroseconds)

	pipePath := flag.String("pipe", DefaultNetPipeName, "ACL-protected local IPC Named Pipe path")
	stateDir := flag.String("state-dir", "", "Persistent tsnet state root directory")
	hostname := flag.String("hostname", "", "Embedded Tailscale hostname override")
	controlURL := flag.String("control-url", "", "Optional Headscale ControlURL")
	autoStart := flag.Bool("autostart", false, "Start embedded tsnet node immediately if persisted state exists")
	hostRelay := flag.Bool("host-relay", false, "Enable host inbound relay automatically once running")
	verbose := flag.Bool("verbose", false, "Verbose tsnet internal logging")
	flag.Parse()

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	daemon := NewNetDaemon(*stateDir, *hostname, *verbose, stop)
	defer daemon.Close()

	if *hostRelay {
		_ = daemon.SetHostRelay(HostRelayConfig{Enabled: true})
	}

	// Only auto-boot tsnet on startup if requested or persisted state already exists for the target mode.
	if *autoStart {
		targetState := filepath.Join(daemon.stateDirForControlURL(*controlURL), "tailscaled.state")
		if _, err := os.Stat(targetState); err == nil {
			if err := daemon.EnsureStarted(*controlURL, "", *hostname); err != nil {
				log.Printf("[core-net] autostart tsnet skipped: %v", err)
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
