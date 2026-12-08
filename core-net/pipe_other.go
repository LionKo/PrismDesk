//go:build !windows

package main

import (
	"net"
	"os"
)

const DefaultNetPipeName = "/tmp/prismdesk-net.sock"

func listenControlPipe(pipePath string) (net.Listener, error) {
	if pipePath == "" {
		pipePath = DefaultNetPipeName
	}
	_ = os.Remove(pipePath)
	return net.Listen("unix", pipePath)
}
