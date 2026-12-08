//go:build !windows

package main

import "time"

func nowMonotonicNs() int64 {
	return time.Now().UnixNano()
}

func processCPUTime() time.Duration {
	return 0
}
