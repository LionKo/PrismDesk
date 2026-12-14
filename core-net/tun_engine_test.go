package main

import (
	"io"
	"net/netip"
	"os"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/tailscale/wireguard-go/tun"
	"golang.org/x/net/dns/dnsmessage"
	"tailscale.com/ipn/ipnlocal"
	"tailscale.com/ipn/store"
	"tailscale.com/net/dns"
	"tailscale.com/net/netmon"
	"tailscale.com/net/packet"
	"tailscale.com/net/tsaddr"
	"tailscale.com/net/tsdial"
	"tailscale.com/tsd"
	"tailscale.com/types/dnstype"
	"tailscale.com/types/ipproto"
	"tailscale.com/types/logid"
	"tailscale.com/util/dnsname"
	"tailscale.com/wgengine"
	"tailscale.com/wgengine/filter"
)

// captureTunDevice is a minimal in-memory tun.Device (intentionally NOT implementing
// IsFakeTun) so tests exercise the exact OS-TUN packet pipeline used with Wintun:
// host outbound packet -> tun.Read -> tstun -> netstack -> MagicDNS -> tun.Write.
type captureTunDevice struct {
	evCh      chan tun.Event
	closeCh   chan struct{}
	closeOnce sync.Once
	outCh     chan []byte // host -> tailscale (fed to tun.Read)
	inCh      chan []byte // tailscale -> host (captured from tun.Write)
	queues    []tun.Queue
}

func newCaptureTunDevice() *captureTunDevice {
	d := &captureTunDevice{
		evCh:    make(chan tun.Event, 4),
		closeCh: make(chan struct{}),
		outCh:   make(chan []byte, 32),
		inCh:    make(chan []byte, 32),
	}
	d.queues = []tun.Queue{d}
	return d
}

func (d *captureTunDevice) File() *os.File { return nil }

func (d *captureTunDevice) Read(slab []byte, packets []tun.ReadPacket) (int, error) {
	select {
	case <-d.closeCh:
		return 0, io.EOF
	case pkt := <-d.outCh:
		off := tun.ReadPacketSpacing
		if off+len(pkt) > len(slab) {
			return 0, io.ErrShortBuffer
		}
		copy(slab[off:], pkt)
		packets[0] = tun.ReadPacket{Offset: off, Size: len(pkt)}
		return 1, nil
	}
}

func (d *captureTunDevice) Write(bufs [][]byte, offset int) (int, error) {
	select {
	case <-d.closeCh:
		return 0, io.ErrClosedPipe
	default:
	}
	for _, b := range bufs {
		if offset <= len(b) {
			cp := append([]byte(nil), b[offset:]...)
			select {
			case d.inCh <- cp:
			default:
			}
		}
	}
	return len(bufs), nil
}

func (d *captureTunDevice) WriteTo(_ int, bufs [][]byte, offset int) (int, error) {
	return d.Write(bufs, offset)
}

func (d *captureTunDevice) Queues() []tun.Queue     { return d.queues }
func (d *captureTunDevice) Flush() error            { return nil }
func (d *captureTunDevice) MTU() (int, error)       { return 1280, nil }
func (d *captureTunDevice) Name() (string, error)   { return "PrismDeskTestTUN", nil }
func (d *captureTunDevice) Events() <-chan tun.Event { return d.evCh }
func (d *captureTunDevice) BatchSize() int          { return 1 }

func (d *captureTunDevice) Close() error {
	d.closeOnce.Do(func() {
		close(d.closeCh)
		close(d.evCh)
	})
	return nil
}

func buildDNSQueryPayload(t *testing.T, id uint16, fqdn string, qtype dnsmessage.Type) []byte {
	t.Helper()
	name, err := dnsmessage.NewName(fqdn)
	if err != nil {
		t.Fatalf("NewName(%q): %v", fqdn, err)
	}
	msg := dnsmessage.Message{
		Header: dnsmessage.Header{
			ID:               id,
			RecursionDesired: true,
		},
		Questions: []dnsmessage.Question{{
			Name:  name,
			Type:  qtype,
			Class: dnsmessage.ClassINET,
		}},
	}
	b, err := msg.Pack()
	if err != nil {
		t.Fatalf("Pack DNS query: %v", err)
	}
	return b
}

func TestWintunNetstackAnswersQuad100MagicDNS(t *testing.T) {
	quietLogf := func(string, ...any) {}

	sys := tsd.NewSystem()
	defer sys.Bus.Get().Close()

	netMon, err := netmon.New(sys.Bus.Get(), quietLogf)
	if err != nil {
		t.Fatalf("netmon.New: %v", err)
	}
	defer netMon.Close()
	sys.Set(netMon)

	dialer := tsdial.NewDialer(netMon)
	dialer.Logf = quietLogf
	dialer.SetBus(sys.Bus.Get())
	defer dialer.Close()
	sys.Set(dialer)

	capTun := newCaptureTunDevice()
	eng, err := wgengine.NewUserspaceEngine(quietLogf, wgengine.Config{
		Tun:           capTun,
		NetMon:        netMon,
		Dialer:        dialer,
		HealthTracker: sys.HealthTracker.Get(),
		ControlKnobs:  sys.ControlKnobs(),
		Metrics:       sys.UserMetricsRegistry(),
		EventBus:      sys.Bus.Get(),
		SetSubsystem:  sys.Set,
	})
	if err != nil {
		_ = capTun.Close()
		t.Fatalf("NewUserspaceEngine: %v", err)
	}
	defer eng.Close()
	sys.Set(eng)
	sys.HealthTracker.Get().SetMetricsRegistry(sys.UserMetricsRegistry())

	ns, err := attachWintunNetstack(quietLogf, sys)
	if err != nil {
		t.Fatalf("attachWintunNetstack: %v", err)
	}
	if ns.ProcessLocalIPs {
		t.Fatalf("expected ProcessLocalIPs=false in OS-level TUN mode so host traffic stays on native Wintun stack")
	}
	if ns.ProcessSubnets != wintunHandleSubnetsInNetstack() {
		t.Fatalf("unexpected ProcessSubnets=%v (want %v)", ns.ProcessSubnets, wintunHandleSubnetsInNetstack())
	}
	if sys.Tun.Get().PreFilterPacketOutboundToWireGuardNetstackIntercept == nil {
		t.Fatalf("netstack did not install outbound service-IP intercept hook on tstun")
	}

	stateDir := t.TempDir()
	st, err := store.New(quietLogf, filepath.Join(stateDir, "tailscaled.state"))
	if err != nil {
		_ = ns.Close()
		t.Fatalf("store.New: %v", err)
	}
	sys.Set(st)

	if w, ok := sys.Tun.GetOK(); ok {
		w.Start()
	}

	var logID logid.PublicID
	lb, err := ipnlocal.NewLocalBackend(quietLogf, logID, sys, wintunLocalBackendLoginFlags())
	if err != nil {
		_ = ns.Close()
		t.Fatalf("NewLocalBackend: %v", err)
	}
	lb.SetVarRoot(stateDir)

	if err := ns.Start(lb); err != nil {
		_ = ns.Close()
		lb.Shutdown()
		t.Fatalf("ns.Start: %v", err)
	}
	defer func() {
		_ = ns.Close()
		lb.Shutdown()
	}()

	// Populate Tailscale's MagicDNS table with synthetic example records.
	peerIP := netip.MustParseAddr("100.64.0.2")
	peerFQDN := dnsname.FQDN("peer-nas.example.ts.net.")
	tailnetSuffix := dnsname.FQDN("example.ts.net.")
	if err := sys.DNSManager.Get().Set(dns.Config{
		AcceptDNS:     true,
		SearchDomains: []dnsname.FQDN{tailnetSuffix},
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			tailnetSuffix: nil, // authoritative MagicDNS suffix answered from Hosts
		},
		Hosts: map[dnsname.FQDN][]netip.Addr{
			peerFQDN: {peerIP},
		},
	}); err != nil {
		t.Fatalf("DNSManager.Set: %v", err)
	}

	selfV4 := netip.MustParseAddr("100.64.0.1")
	selfV6 := netip.MustParseAddr("fd7a:115c:a1e0::1")
	svcV4 := tsaddr.TailscaleServiceIP()
	svcV6 := tsaddr.TailscaleServiceIPv6()

	sendAndExpectDNS := func(name string, srcIP, dstIP netip.Addr, txID uint16, qtype dnsmessage.Type, wantIP4 *netip.Addr) {
		t.Helper()
		qBytes := buildDNSQueryPayload(t, txID, string(peerFQDN), qtype)
		var rawPkt []byte
		if dstIP.Is4() {
			rawPkt = packet.Generate(&packet.UDP4Header{
				IP4Header: packet.IP4Header{
					IPProto: ipproto.UDP,
					Src:     srcIP,
					Dst:     dstIP,
				},
				SrcPort: 54000 + txID,
				DstPort: 53,
			}, qBytes)
		} else {
			rawPkt = packet.Generate(&packet.UDP6Header{
				IP6Header: packet.IP6Header{
					IPProto: ipproto.UDP,
					Src:     srcIP,
					Dst:     dstIP,
				},
				SrcPort: 54000 + txID,
				DstPort: 53,
			}, qBytes)
		}

		capTun.outCh <- rawPkt

		deadline := time.After(3 * time.Second)
		for {
			select {
			case <-deadline:
				t.Fatalf("[%s] timed out waiting for MagicDNS reply from %s:53", name, dstIP)
			case respRaw := <-capTun.inCh:
				var p packet.Parsed
				p.Decode(respRaw)
				if p.IPProto != ipproto.UDP || p.Src.Addr() != dstIP || p.Src.Port() != 53 {
					continue
				}
				var msg dnsmessage.Message
				if err := msg.Unpack(p.Payload()); err != nil {
					t.Fatalf("[%s] unpack DNS reply: %v", name, err)
				}
				if msg.Header.ID != txID {
					continue
				}
				if msg.Header.RCode != dnsmessage.RCodeSuccess {
					t.Fatalf("[%s] expected RCodeSuccess, got %v", name, msg.Header.RCode)
				}
				if wantIP4 != nil {
					if len(msg.Answers) != 1 {
						t.Fatalf("[%s] expected 1 A answer, got %d (%+v)", name, len(msg.Answers), msg.Answers)
					}
					aRec, ok := msg.Answers[0].Body.(*dnsmessage.AResource)
					if !ok {
						t.Fatalf("[%s] expected AResource, got %T", name, msg.Answers[0].Body)
					}
					got := netip.AddrFrom4(aRec.A)
					if got != *wantIP4 {
						t.Fatalf("[%s] expected %s, got %s", name, *wantIP4, got)
					}
				} else if len(msg.Answers) != 0 {
					t.Fatalf("[%s] expected NODATA (0 answers), got %d", name, len(msg.Answers))
				}
				return
			}
		}
	}

	// 1. IPv4 MagicDNS (100.100.100.100:53): A, AAAA (NODATA), and HTTPS/Type 65 (NODATA)
	sendAndExpectDNS("v4-A", selfV4, svcV4, 1, dnsmessage.TypeA, &peerIP)
	sendAndExpectDNS("v4-AAAA", selfV4, svcV4, 2, dnsmessage.TypeAAAA, nil)
	sendAndExpectDNS("v4-HTTPS", selfV4, svcV4, 3, dnsmessage.Type(65), nil)

	// 2. IPv6 MagicDNS (fd7a:115c:a1e0::53:53): A and HTTPS/Type 65
	sendAndExpectDNS("v6-A", selfV6, svcV6, 4, dnsmessage.TypeA, &peerIP)
	sendAndExpectDNS("v6-HTTPS", selfV6, svcV6, 5, dnsmessage.Type(65), nil)

	// 3. Normal peer traffic must NOT be swallowed by netstack's service-IP interceptor.
	peerPkt := packet.Generate(&packet.UDP4Header{
		IP4Header: packet.IP4Header{
			IPProto: ipproto.UDP,
			Src:     selfV4,
			Dst:     peerIP,
		},
		SrcPort: 55000,
		DstPort: 5000,
	}, []byte("hello"))
	var parsed packet.Parsed
	parsed.Decode(peerPkt)
	resp, _ := sys.Tun.Get().PreFilterPacketOutboundToWireGuardNetstackIntercept(&parsed, sys.Tun.Get(), nil)
	if resp != filter.Accept {
		t.Fatalf("expected peer packet to pass through netstack intercept (filter.Accept), got %v", resp)
	}
}
