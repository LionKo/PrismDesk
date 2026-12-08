package main

import (
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"math"
	"net"
	"runtime"
	"sort"
	"sync"
	"sync/atomic"
	"time"
)

// BenchPacketHeader mimics Moonlight/GameStream RTP video packets (fixed 24-byte header + payload).
// Default total packet size = 1024 bytes (matches core-host/src/stream.rs DEFAULT_VIDEO_PACKET_SIZE).
const benchHeaderSize = 24

type BenchConfig struct {
	TargetAddr  string
	Mbps        float64
	PacketSize  int
	Duration    time.Duration
	DrainWindow time.Duration
	DialFn      DialFunc
}

type BenchResult struct {
	TargetAddr      string
	TargetMbps      float64
	PacketSize      int
	Duration        time.Duration
	PacketsSent     uint64
	PacketsReceived uint64
	PacketsLost     uint64
	LossPercent     float64
	OutOfOrder      uint64
	AchievedMbps    float64
	AchievedPPS     float64
	RTTMinMs        float64
	RTTP50Ms        float64
	RTTP95Ms        float64
	RTTP99Ms        float64
	RTTMaxMs        float64
	JitterMs        float64 // RFC 3550 smoothed inter-arrival jitter
	CPUPercentCore  float64 // Total process CPU usage expressed as % of 1 logical core
	NumGoroutines   int
}

func (r BenchResult) String() string {
	return fmt.Sprintf(
		"target=%s | bitrate=%.1f Mbps (achieved=%.2f Mbps, %.0f pps, pkt=%dB) | sent=%d recv=%d lost=%d (%.3f%%) ooo=%d | RTT min/p50/p95/p99/max = %.3f / %.3f / %.3f / %.3f / %.3f ms | jitter=%.3f ms | cpu=%.1f%%(1-core)",
		r.TargetAddr,
		r.TargetMbps,
		r.AchievedMbps,
		r.AchievedPPS,
		r.PacketSize,
		r.PacketsSent,
		r.PacketsReceived,
		r.PacketsLost,
		r.LossPercent,
		r.OutOfOrder,
		r.RTTMinMs,
		r.RTTP50Ms,
		r.RTTP95Ms,
		r.RTTP99Ms,
		r.RTTMaxMs,
		r.JitterMs,
		r.CPUPercentCore,
	)
}

// ServeUDPEchoServer echoes every incoming UDP packet immediately to measure round-trip streaming RTT,
// RFC 3550 jitter, and packet loss under realistic 1KB RTP video traffic (25~80 Mbps).
func ServeUDPEchoServer(ctx context.Context, pc net.PacketConn) error {
	tuneUDPConn(pc)
	go func() {
		<-ctx.Done()
		_ = pc.Close()
	}()

	buf := make([]byte, maxUDPPacketBytes)
	for {
		n, addr, err := pc.ReadFrom(buf)
		if err != nil {
			if ctx.Err() != nil || errors.Is(err, net.ErrClosed) {
				return nil
			}
			continue
		}
		if n >= benchHeaderSize {
			// Stamp server receive timestamp into bytes [16:24] for diagnostics while keeping client send ts intact.
			binary.BigEndian.PutUint64(buf[16:24], uint64(time.Now().UnixNano()))
		}
		_, _ = pc.WriteTo(buf[:n], addr)
	}
}

// RunUDPStreamBench paces 1KB UDP packets at the requested Mbps and computes RTT percentiles,
// RFC 3550 jitter, packet loss, and out-of-order counts.
func RunUDPStreamBench(ctx context.Context, cfg BenchConfig) (BenchResult, error) {
	if cfg.PacketSize < benchHeaderSize {
		cfg.PacketSize = 1024
	}
	if cfg.Mbps <= 0 {
		cfg.Mbps = 30
	}
	if cfg.Duration <= 0 {
		cfg.Duration = 5 * time.Second
	}
	if cfg.DrainWindow <= 0 {
		cfg.DrainWindow = 500 * time.Millisecond
	}
	dialFn := cfg.DialFn
	if dialFn == nil {
		d := &net.Dialer{Timeout: 5 * time.Second}
		dialFn = d.DialContext
	}

	conn, err := dialFn(ctx, "udp", cfg.TargetAddr)
	if err != nil {
		return BenchResult{}, fmt.Errorf("dial udp %s: %w", cfg.TargetAddr, err)
	}
	defer conn.Close()
	tuneUDPConn(conn)

	// Target packet pacing calculation:
	// bytes/sec = Mbps * 1_000_000 / 8; packets/sec = bytes/sec / PacketSize
	targetBytesPerSec := cfg.Mbps * 1_000_000.0 / 8.0
	targetPPS := targetBytesPerSec / float64(cfg.PacketSize)
	intervalNs := 1e9 / targetPPS

	benchEpochNs := nowMonotonicNs()

	var (
		recvCount   atomic.Uint64
		oooCount    atomic.Uint64
		rttMu       sync.Mutex
		rttsMs      = make([]float64, 0, int(targetPPS*cfg.Duration.Seconds())+1024)
		jitterNs    float64
		prevTransit int64
		hasPrev     bool
		maxSeqSeen  uint64
	)

	recvDone := make(chan struct{})
	recvCtx, cancelRecv := context.WithCancel(ctx)
	defer cancelRecv()

	go func() {
		defer close(recvDone)
		buf := make([]byte, maxUDPPacketBytes)
		for {
			_ = conn.SetReadDeadline(time.Now().Add(200 * time.Millisecond))
			n, rerr := conn.Read(buf)
			if rerr != nil {
				if ne, ok := rerr.(net.Error); ok && ne.Timeout() {
					if recvCtx.Err() != nil {
						return
					}
					continue
				}
				return
			}
			if n < benchHeaderSize {
				continue
			}

			recvRelNs := nowMonotonicNs() - benchEpochNs
			seq := binary.BigEndian.Uint64(buf[0:8])
			sendRelNs := int64(binary.BigEndian.Uint64(buf[8:16]))
			rttNs := recvRelNs - sendRelNs
			if rttNs < 0 {
				rttNs = 0
			}

			recvCount.Add(1)
			rttMu.Lock()
			if seq < maxSeqSeen {
				oooCount.Add(1)
			} else {
				maxSeqSeen = seq
			}
			rttsMs = append(rttsMs, float64(rttNs)/1e6)

			// RFC 3550 smoothed jitter estimator on RTT/transit delta
			if hasPrev {
				d := math.Abs(float64(rttNs - prevTransit))
				jitterNs += (d - jitterNs) / 16.0
			}
			prevTransit = rttNs
			hasPrev = true
			rttMu.Unlock()
		}
	}()

	payload := make([]byte, cfg.PacketSize)
	for i := benchHeaderSize; i < len(payload); i++ {
		payload[i] = byte(i & 0xFF)
	}

	start := time.Now()
	cpuStart := processCPUTime()
	deadline := start.Add(cfg.Duration)
	var sent uint64

	// Smooth burst-aware pacing: Windows timer granularity can be ~0.5-15ms, so use short batching
	// (up to 1ms slices) instead of sleeping per packet.
	const pacingQuantum = 500 * time.Microsecond
	for {
		now := time.Now()
		if !now.Before(deadline) || ctx.Err() != nil {
			break
		}

		elapsedNs := float64(nowMonotonicNs() - benchEpochNs)
		expectedSent := uint64(elapsedNs/intervalNs) + 1
		if sent >= expectedSent {
			// Spin-sleep briefly for accurate high-bitrate pacing on Windows
			sleepFor := time.Duration(float64(sent+1)*intervalNs - elapsedNs)
			if sleepFor > pacingQuantum {
				time.Sleep(pacingQuantum)
			} else {
				runtime.Gosched()
			}
			continue
		}

		// Cap single burst to avoid artificial queue spikes
		burstLimit := sent + 32
		if expectedSent < burstLimit {
			burstLimit = expectedSent
		}
		for sent < burstLimit {
			sent++
			binary.BigEndian.PutUint64(payload[0:8], sent)
			binary.BigEndian.PutUint64(payload[8:16], uint64(nowMonotonicNs()-benchEpochNs))
			binary.BigEndian.PutUint64(payload[16:24], 0)
			if _, werr := conn.Write(payload); werr != nil {
				cancelRecv()
				<-recvDone
				return BenchResult{}, fmt.Errorf("write udp packet %d: %w", sent, werr)
			}
		}
	}

	elapsed := time.Since(start)
	cpuDelta := processCPUTime() - cpuStart
	// Drain in-flight echoes
	select {
	case <-time.After(cfg.DrainWindow):
	case <-ctx.Done():
	}
	cancelRecv()
	<-recvDone

	rttMu.Lock()
	sort.Float64s(rttsMs)
	res := BenchResult{
		TargetAddr:      cfg.TargetAddr,
		TargetMbps:      cfg.Mbps,
		PacketSize:      cfg.PacketSize,
		Duration:        elapsed,
		PacketsSent:     sent,
		PacketsReceived: recvCount.Load(),
		OutOfOrder:      oooCount.Load(),
		JitterMs:        jitterNs / 1e6,
		CPUPercentCore:  cpuDelta.Seconds() / elapsed.Seconds() * 100.0,
		NumGoroutines:   runtime.NumGoroutine(),
	}
	if len(rttsMs) > 0 {
		res.RTTMinMs = rttsMs[0]
		res.RTTP50Ms = percentile(rttsMs, 0.50)
		res.RTTP95Ms = percentile(rttsMs, 0.95)
		res.RTTP99Ms = percentile(rttsMs, 0.99)
		res.RTTMaxMs = rttsMs[len(rttsMs)-1]
	}
	rttMu.Unlock()

	if res.PacketsSent > res.PacketsReceived {
		res.PacketsLost = res.PacketsSent - res.PacketsReceived
	}
	if res.PacketsSent > 0 {
		res.LossPercent = float64(res.PacketsLost) * 100.0 / float64(res.PacketsSent)
	}
	if elapsed.Seconds() > 0 {
		res.AchievedPPS = float64(res.PacketsReceived) / elapsed.Seconds()
		res.AchievedMbps = float64(res.PacketsReceived*uint64(cfg.PacketSize)) * 8.0 / (elapsed.Seconds() * 1_000_000.0)
	}
	return res, nil
}

func percentile(sorted []float64, p float64) float64 {
	if len(sorted) == 0 {
		return 0
	}
	idx := int(math.Ceil(p*float64(len(sorted)))) - 1
	if idx < 0 {
		idx = 0
	}
	if idx >= len(sorted) {
		idx = len(sorted) - 1
	}
	return sorted[idx]
}
