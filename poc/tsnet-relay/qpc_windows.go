//go:build windows

package main

import (
	"sync"
	"time"
	"unsafe"

	"golang.org/x/sys/windows"
)

var (
	qpcOnce   sync.Once
	qpcFreq   int64
	k32       = windows.NewLazySystemDLL("kernel32.dll")
	procQPC   = k32.NewProc("QueryPerformanceCounter")
	procQPF   = k32.NewProc("QueryPerformanceFrequency")
)

func initQPC() {
	qpcOnce.Do(func() {
		var freq int64
		_, _, _ = procQPF.Call(uintptr(unsafe.Pointer(&freq)))
		if freq > 0 {
			qpcFreq = freq
		}
	})
}

// nowMonotonicNs returns a high-resolution (~100ns) monotonic timestamp using Windows QPC.
func nowMonotonicNs() int64 {
	initQPC()
	if qpcFreq <= 0 {
		return time.Now().UnixNano()
	}
	var cnt int64
	_, _, _ = procQPC.Call(uintptr(unsafe.Pointer(&cnt)))
	// Split quotient/remainder to avoid int64 overflow on long uptimes.
	sec := cnt / qpcFreq
	rem := cnt % qpcFreq
	return sec*1_000_000_000 + (rem*1_000_000_000)/qpcFreq
}

// processCPUTime returns total user+kernel CPU time consumed by the current process.
func processCPUTime() time.Duration {
	h := windows.CurrentProcess()
	var creation, exit, kernel, user windows.Filetime
	if err := windows.GetProcessTimes(h, &creation, &exit, &kernel, &user); err != nil {
		return 0
	}
	total100ns := int64(kernel.HighDateTime)<<32 | int64(kernel.LowDateTime)
	total100ns += int64(user.HighDateTime)<<32 | int64(user.LowDateTime)
	return time.Duration(total100ns) * 100 * time.Nanosecond
}
