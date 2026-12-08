package main

import (
	"context"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"sync"
	"sync/atomic"
	"time"
)

// Default PrismDesk / GameStream ports (mirrors core-host/src/lib.rs & docs/ARCHITECTURE.md).
var (
	DefaultTCPPorts = []int{47989, 47984, 48010}
	DefaultUDPPorts = []int{47998, 47999, 48000}
)

const (
	udpSocketBufferBytes = 4 * 1024 * 1024 // 4 MiB socket buffers to prevent burst drops at 60-80 Mbps
	maxUDPPacketBytes    = 65535
	udpSessionIdleTTL    = 90 * time.Second
)

var udpBufPool = sync.Pool{
	New: func() any {
		b := make([]byte, maxUDPPacketBytes)
		return &b
	},
}

// RelayStats tracks live traffic counters across all active TCP/UDP relays.
type RelayStats struct {
	TCPConnsActive atomic.Int64
	TCPConnsTotal  atomic.Int64
	UDPSessions    atomic.Int64
	BytesUp        atomic.Uint64
	BytesDown      atomic.Uint64
	PacketsUp      atomic.Uint64
	PacketsDown    atomic.Uint64
	Errors         atomic.Uint64
}

// StatsSnapshot holds a point-in-time delta measurement.
type StatsSnapshot struct {
	TCPConnsActive int64
	UDPSessions    int64
	UpMbps         float64
	DownMbps       float64
	UpPPS          float64
	DownPPS        float64
	Errors         uint64
}

func (s *RelayStats) StartTelemetryLoop(ctx context.Context, interval time.Duration, onTick func(StatsSnapshot)) {
	ticker := time.NewTicker(interval)
	defer ticker.Stop()

	prevUpB := s.BytesUp.Load()
	prevDownB := s.BytesDown.Load()
	prevUpP := s.PacketsUp.Load()
	prevDownP := s.PacketsDown.Load()
	prevTime := time.Now()

	for {
		select {
		case <-ctx.Done():
			return
		case now := <-ticker.C:
			dt := now.Sub(prevTime).Seconds()
			if dt <= 0 {
				continue
			}
			curUpB := s.BytesUp.Load()
			curDownB := s.BytesDown.Load()
			curUpP := s.PacketsUp.Load()
			curDownP := s.PacketsDown.Load()

			snap := StatsSnapshot{
				TCPConnsActive: s.TCPConnsActive.Load(),
				UDPSessions:    s.UDPSessions.Load(),
				UpMbps:         float64(curUpB-prevUpB) * 8 / (dt * 1_000_000),
				DownMbps:       float64(curDownB-prevDownB) * 8 / (dt * 1_000_000),
				UpPPS:          float64(curUpP-prevUpP) / dt,
				DownPPS:        float64(curDownP-prevDownP) / dt,
				Errors:         s.Errors.Load(),
			}

			prevUpB, prevDownB, prevUpP, prevDownP, prevTime = curUpB, curDownB, curUpP, curDownP, now
			onTick(snap)
		}
	}
}

// DialFunc abstracts dialing TCP or UDP via either tsnet.Server.Dial or standard net.Dialer.
type DialFunc func(ctx context.Context, network, addr string) (net.Conn, error)

// PeerAuthorizer optionally verifies an incoming peer address (e.g., tsnet LocalClient.WhoIs).
type PeerAuthorizer func(ctx context.Context, remoteAddr string) (string, error)

// ServeTCPRelay accepts connections from ln and forwards each stream to targetAddr using dialFn.
func ServeTCPRelay(
	ctx context.Context,
	label string,
	ln net.Listener,
	targetAddr string,
	dialFn DialFunc,
	authFn PeerAuthorizer,
	stats *RelayStats,
) error {
	go func() {
		<-ctx.Done()
		_ = ln.Close()
	}()

	for {
		src, err := ln.Accept()
		if err != nil {
			if ctx.Err() != nil || errors.Is(err, net.ErrClosed) {
				return nil
			}
			stats.Errors.Add(1)
			log.Printf("[%s] accept error: %v", label, err)
			continue
		}

		go func(clientConn net.Conn) {
			defer clientConn.Close()
			remoteStr := clientConn.RemoteAddr().String()

			if authFn != nil {
				whoInfo, authErr := authFn(ctx, remoteStr)
				if authErr != nil {
					log.Printf("[%s] REJECTED %s: %v", label, remoteStr, authErr)
					return
				}
				log.Printf("[%s] ALLOWED %s (%s)", label, remoteStr, whoInfo)
			}

			dialCtx, cancel := context.WithTimeout(ctx, 10*time.Second)
			dst, err := dialFn(dialCtx, "tcp", targetAddr)
			cancel()
			if err != nil {
				stats.Errors.Add(1)
				log.Printf("[%s] dial %s failed for %s: %v", label, targetAddr, remoteStr, err)
				return
			}
			defer dst.Close()

			if tc, ok := clientConn.(*net.TCPConn); ok {
				_ = tc.SetNoDelay(true)
			}
			if tc, ok := dst.(*net.TCPConn); ok {
				_ = tc.SetNoDelay(true)
			}

			stats.TCPConnsActive.Add(1)
			stats.TCPConnsTotal.Add(1)
			defer stats.TCPConnsActive.Add(-1)

			var wg sync.WaitGroup
			wg.Add(2)
			go func() {
				defer wg.Done()
				n, _ := io.Copy(dst, clientConn)
				stats.BytesUp.Add(uint64(n))
				if cw, ok := dst.(interface{ CloseWrite() error }); ok {
					_ = cw.CloseWrite()
				}
			}()
			go func() {
				defer wg.Done()
				n, _ := io.Copy(clientConn, dst)
				stats.BytesDown.Add(uint64(n))
				if cw, ok := clientConn.(interface{ CloseWrite() error }); ok {
					_ = cw.CloseWrite()
				}
			}()
			wg.Wait()
		}(src)
	}
}

type udpSession struct {
	clientAddr net.Addr
	upstream   net.Conn
	lastActive atomic.Int64
	closeOnce  sync.Once
}

func (u *udpSession) touch() {
	u.lastActive.Store(time.Now().UnixNano())
}

func (u *udpSession) close() {
	u.closeOnce.Do(func() {
		_ = u.upstream.Close()
	})
}

func tuneUDPConn(conn any) {
	type bufSetter interface {
		SetReadBuffer(int) error
		SetWriteBuffer(int) error
	}
	if bs, ok := conn.(bufSetter); ok {
		_ = bs.SetReadBuffer(udpSocketBufferBytes)
		_ = bs.SetWriteBuffer(udpSocketBufferBytes)
	}
}

// ServeUDPRelay forwards datagrams bidirectionally between a listening PacketConn and a target UDP endpoint.
// Each unique remote client address gets a dedicated upstream UDP connection so GameStream / ENet / RTP
// source-port learning works identically to direct connections.
func ServeUDPRelay(
	ctx context.Context,
	label string,
	pc net.PacketConn,
	targetAddr string,
	dialFn DialFunc,
	authFn PeerAuthorizer,
	stats *RelayStats,
) error {
	tuneUDPConn(pc)

	go func() {
		<-ctx.Done()
		_ = pc.Close()
	}()

	var (
		mu       sync.RWMutex
		sessions = make(map[string]*udpSession)
	)

	// Reap idle UDP sessions periodically so long-running relays never leak sockets.
	go func() {
		ticker := time.NewTicker(15 * time.Second)
		defer ticker.Stop()
		for {
			select {
			case <-ctx.Done():
				mu.Lock()
				for k, s := range sessions {
					s.close()
					delete(sessions, k)
					stats.UDPSessions.Add(-1)
				}
				mu.Unlock()
				return
			case <-ticker.C:
				cutoff := time.Now().Add(-udpSessionIdleTTL).UnixNano()
				mu.Lock()
				for k, s := range sessions {
					if s.lastActive.Load() < cutoff {
						s.close()
						delete(sessions, k)
						stats.UDPSessions.Add(-1)
					}
				}
				mu.Unlock()
			}
		}
	}()

	readBuf := make([]byte, maxUDPPacketBytes)
	for {
		n, clientAddr, err := pc.ReadFrom(readBuf)
		if err != nil {
			if ctx.Err() != nil || errors.Is(err, net.ErrClosed) {
				return nil
			}
			stats.Errors.Add(1)
			continue
		}

		key := clientAddr.String()
		mu.RLock()
		sess := sessions[key]
		mu.RUnlock()

		if sess == nil {
			if authFn != nil {
				whoInfo, authErr := authFn(ctx, key)
				if authErr != nil {
					log.Printf("[%s] REJECTED UDP %s: %v", label, key, authErr)
					continue
				}
				log.Printf("[%s] ALLOWED UDP %s (%s)", label, key, whoInfo)
			}

			dialCtx, cancel := context.WithTimeout(ctx, 5*time.Second)
			up, dialErr := dialFn(dialCtx, "udp", targetAddr)
			cancel()
			if dialErr != nil {
				stats.Errors.Add(1)
				log.Printf("[%s] dial UDP %s failed for %s: %v", label, targetAddr, key, dialErr)
				continue
			}
			tuneUDPConn(up)

			sess = &udpSession{
				clientAddr: clientAddr,
				upstream:   up,
			}
			sess.touch()

			mu.Lock()
			if existing := sessions[key]; existing != nil {
				up.Close()
				sess = existing
			} else {
				sessions[key] = sess
				stats.UDPSessions.Add(1)
				go func(sessionKey string, s *udpSession) {
					defer func() {
						s.close()
						mu.Lock()
						if sessions[sessionKey] == s {
							delete(sessions, sessionKey)
							stats.UDPSessions.Add(-1)
						}
						mu.Unlock()
					}()

					bufPtr := udpBufPool.Get().(*[]byte)
					defer udpBufPool.Put(bufPtr)
					buf := *bufPtr

					for {
						rn, rerr := s.upstream.Read(buf)
						if rerr != nil {
							return
						}
						s.touch()
						if _, werr := pc.WriteTo(buf[:rn], s.clientAddr); werr != nil {
							stats.Errors.Add(1)
							return
						}
						stats.BytesDown.Add(uint64(rn))
						stats.PacketsDown.Add(1)
					}
				}(key, sess)
			}
			mu.Unlock()
		}

		sess.touch()
		if _, werr := sess.upstream.Write(readBuf[:n]); werr != nil {
			stats.Errors.Add(1)
			sess.close()
			continue
		}
		stats.BytesUp.Add(uint64(n))
		stats.PacketsUp.Add(1)
	}
}

func formatPorts(ports []int) string {
	return fmt.Sprintf("%v", ports)
}
