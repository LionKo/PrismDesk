package main

import (
	"context"
	"errors"
	"io"
	"log"
	"net"
	"sync"
	"sync/atomic"
	"time"
)

var (
	DefaultTCPPorts = []int{47989, 47984, 48010}
	DefaultUDPPorts = []int{47998, 47999, 48000}
)

const (
	// Keep UDP socket buffers bounded (512 KB) to avoid multi-second stale video
	// bufferbloat during temporary network/consumer stalls while still absorbing
	// 100+ Mbps bursts cleanly.
	udpSocketBufferBytes = 512 * 1024
	maxUDPPacketBytes    = 65535
	udpSessionIdleTTL    = 90 * time.Second
)

var udpBufPool = sync.Pool{
	New: func() any {
		b := make([]byte, maxUDPPacketBytes)
		return &b
	},
}

// DialFunc abstracts dialing TCP or UDP via either tsnet.Server.Dial or standard net.Dialer.
type DialFunc func(ctx context.Context, network, addr string) (net.Conn, error)

// ForwardedConnMeta maps a local ephemeral TCP source port (opened by host-side relay to 127.0.0.1)
// back to the authentic Tailscale peer remote address so core-host can verify WhoIs without spoofing.
type ForwardedConnMeta struct {
	RemoteAddr string
	RemoteIP   string
	LocalPort  int
	OpenedAt   time.Time
}

type ForwardedPeerTracker struct {
	mu    sync.RWMutex
	bySrc map[int]ForwardedConnMeta
}

func NewForwardedPeerTracker() *ForwardedPeerTracker {
	return &ForwardedPeerTracker{
		bySrc: make(map[int]ForwardedConnMeta),
	}
}

func (t *ForwardedPeerTracker) Register(localPort int, remoteAddr string) {
	if t == nil || localPort <= 0 {
		return
	}
	remoteIP, _, err := net.SplitHostPort(remoteAddr)
	if err != nil {
		remoteIP = remoteAddr
	}
	t.mu.Lock()
	t.bySrc[localPort] = ForwardedConnMeta{
		RemoteAddr: remoteAddr,
		RemoteIP:   remoteIP,
		LocalPort:  localPort,
		OpenedAt:   time.Now(),
	}
	t.mu.Unlock()
}

func (t *ForwardedPeerTracker) Unregister(localPort int) {
	if t == nil || localPort <= 0 {
		return
	}
	t.mu.Lock()
	delete(t.bySrc, localPort)
	t.mu.Unlock()
}

func (t *ForwardedPeerTracker) Lookup(localPort int) (ForwardedConnMeta, bool) {
	if t == nil || localPort <= 0 {
		return ForwardedConnMeta{}, false
	}
	t.mu.RLock()
	meta, ok := t.bySrc[localPort]
	t.mu.RUnlock()
	return meta, ok
}

type RelayStats struct {
	TCPConnsActive atomic.Int64
	UDPSessions    atomic.Int64
	BytesUp        atomic.Uint64
	BytesDown      atomic.Uint64
	Errors         atomic.Uint64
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

// ServeTCPRelay accepts streams from ln and forwards each connection to targetAddr using dialFn.
// If tracker != nil, it registers the local outbound TCP source port for authentic WhoIs lookup.
// If transformDown != nil, each downstream chunk (target -> client) is passed through transformDown
// (used for lightweight plaintext HTTP <HttpsPort> and RTSP server_port= port rewriting).
func ServeTCPRelay(
	ctx context.Context,
	label string,
	ln net.Listener,
	targetAddr string,
	dialFn DialFunc,
	tracker *ForwardedPeerTracker,
	stats *RelayStats,
) error {
	return ServeTCPRelayWithTransform(ctx, label, ln, targetAddr, dialFn, tracker, stats, nil)
}

func ServeTCPRelayWithTransform(
	ctx context.Context,
	label string,
	ln net.Listener,
	targetAddr string,
	dialFn DialFunc,
	tracker *ForwardedPeerTracker,
	stats *RelayStats,
	transformDown func([]byte) []byte,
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
			if stats != nil {
				stats.Errors.Add(1)
			}
			continue
		}

		go func(clientConn net.Conn) {
			defer clientConn.Close()
			remoteStr := clientConn.RemoteAddr().String()

			dialCtx, cancel := context.WithTimeout(ctx, 10*time.Second)
			dst, err := dialFn(dialCtx, "tcp", targetAddr)
			cancel()
			if err != nil {
				if stats != nil {
					stats.Errors.Add(1)
				}
				log.Printf("[%s] dial %s failed for %s: %v", label, targetAddr, remoteStr, err)
				return
			}
			defer dst.Close()
			// A cancelled tunnel must also release established connections,
			// including HTTP keep-alives still held by a mobile URL session.
			stopClose := context.AfterFunc(ctx, func() {
				_ = clientConn.Close()
				_ = dst.Close()
			})
			defer stopClose()

			if tc, ok := clientConn.(*net.TCPConn); ok {
				_ = tc.SetNoDelay(true)
			}
			var registeredPort int
			if tc, ok := dst.(*net.TCPConn); ok {
				_ = tc.SetNoDelay(true)
				if tracker != nil {
					if la, ok := tc.LocalAddr().(*net.TCPAddr); ok && la.Port > 0 {
						registeredPort = la.Port
						tracker.Register(registeredPort, remoteStr)
					}
				}
			}
			if registeredPort > 0 {
				defer tracker.Unregister(registeredPort)
			}

			if stats != nil {
				stats.TCPConnsActive.Add(1)
				defer stats.TCPConnsActive.Add(-1)
			}

			var wg sync.WaitGroup
			wg.Add(2)
			go func() {
				defer wg.Done()
				n, _ := io.Copy(dst, clientConn)
				if stats != nil {
					stats.BytesUp.Add(uint64(n))
				}
				if cw, ok := dst.(interface{ CloseWrite() error }); ok {
					_ = cw.CloseWrite()
				}
			}()
			go func() {
				defer wg.Done()
				if transformDown == nil {
					n, _ := io.Copy(clientConn, dst)
					if stats != nil {
						stats.BytesDown.Add(uint64(n))
					}
				} else {
					buf := make([]byte, 32*1024)
					for {
						rn, rerr := dst.Read(buf)
						if rn > 0 {
							out := transformDown(buf[:rn])
							wn, werr := clientConn.Write(out)
							if stats != nil {
								stats.BytesDown.Add(uint64(wn))
							}
							if werr != nil {
								break
							}
						}
						if rerr != nil {
							break
						}
					}
				}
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

func ServeUDPRelay(
	ctx context.Context,
	label string,
	pc net.PacketConn,
	targetAddr string,
	dialFn DialFunc,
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
					if stats != nil {
						stats.UDPSessions.Add(-1)
					}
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
						if stats != nil {
							stats.UDPSessions.Add(-1)
						}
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
			if stats != nil {
				stats.Errors.Add(1)
			}
			continue
		}

		key := clientAddr.String()
		mu.RLock()
		sess := sessions[key]
		mu.RUnlock()

		if sess == nil {
			dialCtx, cancel := context.WithTimeout(ctx, 5*time.Second)
			up, dialErr := dialFn(dialCtx, "udp", targetAddr)
			cancel()
			if dialErr != nil {
				if stats != nil {
					stats.Errors.Add(1)
				}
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
			if ctx.Err() != nil {
				mu.Unlock()
				sess.close()
				return nil
			}
			if existing := sessions[key]; existing != nil {
				_ = up.Close()
				sess = existing
			} else {
				sessions[key] = sess
				if stats != nil {
					stats.UDPSessions.Add(1)
				}
				go func(sessionKey string, s *udpSession) {
					defer func() {
						s.close()
						mu.Lock()
						if sessions[sessionKey] == s {
							delete(sessions, sessionKey)
							if stats != nil {
								stats.UDPSessions.Add(-1)
							}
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
							if stats != nil {
								stats.Errors.Add(1)
							}
							return
						}
						if stats != nil {
							stats.BytesDown.Add(uint64(rn))
						}
					}
				}(key, sess)
			}
			mu.Unlock()
		}

		sess.touch()
		if _, werr := sess.upstream.Write(readBuf[:n]); werr != nil {
			if stats != nil {
				stats.Errors.Add(1)
			}
			sess.close()
			continue
		}
		if stats != nil {
			stats.BytesUp.Add(uint64(n))
		}
	}
}
