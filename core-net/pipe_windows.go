//go:build windows

package main

import (
	"net"

	"github.com/tailscale/go-winio"
)

const (
	DefaultNetPipeName = `\\.\pipe\PrismDeskNetIPC`
	// Matches core-host/src/ipc.rs PIPE_ACL_SDDL:
	// LocalSystem (SY), Built-in Administrators (BA), Owner (OW) get Generic All;
	// local Interactive User (IU) gets Generic Read/Write. Remote clients are denied by DACL.
	NetPipeSDDL = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)(A;;GRGW;;;IU)"
)

func listenControlPipe(pipePath string) (net.Listener, error) {
	if pipePath == "" {
		pipePath = DefaultNetPipeName
	}
	return winio.ListenPipe(pipePath, &winio.PipeConfig{
		SecurityDescriptor: NetPipeSDDL,
		InputBufferSize:    64 * 1024,
		OutputBufferSize:   64 * 1024,
	})
}
