//! Real ENet UDP server & client wrapper backed by the vendored `moonlight-common-c` ENet C stack.
//!
//! All ENet C symbols are statically prefixed (`pd_host_enet_*`) via `csrc/host_enet_prefix.h`
//! so `prismdesk-host` and `prismdesk-client` can be linked into the same binary without any
//! duplicate symbol collisions.

use std::ffi::{c_char, c_void, CString};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::OnceLock;

#[repr(C)]
struct RawEnetHost {
    _private: [u8; 0],
}

#[repr(C)]
struct RawEnetEvent {
    event_type: i32,
    peer_id: u32,
    channel_id: u8,
    _pad: [u8; 3],
    connect_data: u32,
    peer_ipv4_be: u32,
    peer_port: u16,
    _pad2: u16,
    data: *const u8,
    data_len: u32,
    raw_packet: *mut c_void,
}

extern "C" {
    fn pd_enet_initialize() -> i32;
    fn pd_enet_server_create(
        port: u16,
        max_peers: u32,
        max_channels: u32,
        out_bound_port: *mut u16,
    ) -> *mut RawEnetHost;
    fn pd_enet_client_create(max_channels: u32) -> *mut RawEnetHost;
    fn pd_enet_client_connect_ipv4(
        host: *mut RawEnetHost,
        ip: *const c_char,
        port: u16,
        channels: u32,
        connect_data: u32,
    ) -> u32;
    fn pd_enet_host_service(
        host: *mut RawEnetHost,
        timeout_ms: u32,
        out_event: *mut RawEnetEvent,
    ) -> i32;
    fn pd_enet_event_free(ev: *mut RawEnetEvent);
    fn pd_enet_peer_send(
        host: *mut RawEnetHost,
        peer_id: u32,
        channel_id: u8,
        data: *const u8,
        len: u32,
        reliable: i32,
    ) -> i32;
    fn pd_enet_host_flush(host: *mut RawEnetHost);
    fn pd_enet_peer_disconnect(host: *mut RawEnetHost, peer_id: u32, data: u32);
    fn pd_enet_peer_rtt_ms(host: *mut RawEnetHost, peer_id: u32) -> u32;
    fn pd_enet_host_destroy(host: *mut RawEnetHost);
}

static ENET_INIT: OnceLock<Result<(), String>> = OnceLock::new();

pub fn ensure_enet_initialized() -> Result<(), String> {
    ENET_INIT
        .get_or_init(|| {
            let rc = unsafe { pd_enet_initialize() };
            if rc == 0 {
                Ok(())
            } else {
                Err(format!("enet_initialize failed with code {rc}"))
            }
        })
        .clone()
}

/// High-level ENet event returned by `EnetHostHandle::service`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnetEvent {
    Connect {
        peer_id: u32,
        peer_addr: SocketAddr,
        connect_data: u32,
    },
    Disconnect {
        peer_id: u32,
        peer_addr: SocketAddr,
        data: u32,
    },
    Receive {
        peer_id: u32,
        peer_addr: SocketAddr,
        channel_id: u8,
        payload: Vec<u8>,
    },
}

/// Safe RAII wrapper around an ENet UDP host (server or client).
///
/// ENet hosts are not thread-safe for concurrent access, so `EnetServer` is `Send` (movable to
/// its dedicated OS/blocking thread) but intentionally `!Sync`.
pub struct EnetServer {
    raw: *mut RawEnetHost,
    bound_port: u16,
}

unsafe impl Send for EnetServer {}

impl EnetServer {
    /// Creates an ENet UDP server bound to `0.0.0.0:<port>` (`0` selects an ephemeral port).
    pub fn bind(port: u16, max_peers: u32, max_channels: u32) -> Result<Self, std::io::Error> {
        ensure_enet_initialized()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;

        let mut bound_port = 0u16;
        let raw = unsafe {
            pd_enet_server_create(port, max_peers.max(1), max_channels.max(1), &mut bound_port)
        };
        if raw.is_null() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                format!("failed to bind ENet UDP server on port {port}"),
            ));
        }

        Ok(Self { raw, bound_port })
    }

    /// Creates an outbound ENet UDP client (used for loopback protocol tests).
    pub fn create_client(max_channels: u32) -> Result<Self, std::io::Error> {
        ensure_enet_initialized()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;

        let raw = unsafe { pd_enet_client_create(max_channels.max(1)) };
        if raw.is_null() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "failed to create ENet UDP client",
            ));
        }

        Ok(Self { raw, bound_port: 0 })
    }

    /// Initiates an outbound ENet connection to an IPv4 endpoint, returning its 1-based `peer_id`.
    pub fn connect_ipv4(
        &mut self,
        ip: &str,
        port: u16,
        channels: u32,
        connect_data: u32,
    ) -> Result<u32, std::io::Error> {
        let c_ip = CString::new(ip).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid IP string")
        })?;
        let peer_id = unsafe {
            pd_enet_client_connect_ipv4(self.raw, c_ip.as_ptr(), port, channels.max(1), connect_data)
        };
        if peer_id == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("enet_host_connect to {ip}:{port} failed"),
            ));
        }
        Ok(peer_id)
    }

    pub fn local_port(&self) -> u16 {
        self.bound_port
    }

    /// Pumps ENet timers/ACKs and returns the next event within `timeout_ms` milliseconds.
    pub fn service(&mut self, timeout_ms: u32) -> Result<Option<EnetEvent>, std::io::Error> {
        let mut raw_ev = RawEnetEvent {
            event_type: 0,
            peer_id: 0,
            channel_id: 0,
            _pad: [0; 3],
            connect_data: 0,
            peer_ipv4_be: 0,
            peer_port: 0,
            _pad2: 0,
            data: std::ptr::null(),
            data_len: 0,
            raw_packet: std::ptr::null_mut(),
        };

        let rc = unsafe { pd_enet_host_service(self.raw, timeout_ms, &mut raw_ev) };
        if rc < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("enet_host_service error {rc}"),
            ));
        }
        if rc == 0 {
            return Ok(None);
        }

        let ip = Ipv4Addr::from(u32::from_be(raw_ev.peer_ipv4_be));
        let peer_addr = SocketAddr::V4(SocketAddrV4::new(ip, raw_ev.peer_port));

        let ev = match raw_ev.event_type {
            1 => Some(EnetEvent::Connect {
                peer_id: raw_ev.peer_id,
                peer_addr,
                connect_data: raw_ev.connect_data,
            }),
            2 => Some(EnetEvent::Disconnect {
                peer_id: raw_ev.peer_id,
                peer_addr,
                data: raw_ev.connect_data,
            }),
            3 => {
                let payload = if !raw_ev.data.is_null() && raw_ev.data_len > 0 {
                    unsafe { std::slice::from_raw_parts(raw_ev.data, raw_ev.data_len as usize) }
                        .to_vec()
                } else {
                    Vec::new()
                };
                unsafe { pd_enet_event_free(&mut raw_ev) };
                Some(EnetEvent::Receive {
                    peer_id: raw_ev.peer_id,
                    peer_addr,
                    channel_id: raw_ev.channel_id,
                    payload,
                })
            }
            _ => None,
        };

        Ok(ev)
    }

    pub fn send(
        &mut self,
        peer_id: u32,
        channel_id: u8,
        data: &[u8],
        reliable: bool,
    ) -> Result<(), std::io::Error> {
        let rc = unsafe {
            pd_enet_peer_send(
                self.raw,
                peer_id,
                channel_id,
                data.as_ptr(),
                data.len() as u32,
                if reliable { 1 } else { 0 },
            )
        };
        if rc != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("enet_peer_send failed with code {rc}"),
            ));
        }
        Ok(())
    }

    pub fn flush(&mut self) {
        unsafe { pd_enet_host_flush(self.raw) };
    }

    pub fn disconnect_peer(&mut self, peer_id: u32, data: u32) {
        unsafe { pd_enet_peer_disconnect(self.raw, peer_id, data) };
    }

    /// Returns the most recent measured ENet round-trip time in milliseconds for a connected peer.
    pub fn peer_rtt_ms(&self, peer_id: u32) -> Option<u32> {
        let rtt = unsafe { pd_enet_peer_rtt_ms(self.raw, peer_id) };
        if rtt > 0 {
            Some(rtt)
        } else {
            None
        }
    }
}

impl Drop for EnetServer {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { pd_enet_host_destroy(self.raw) };
            self.raw = std::ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enet_server_and_client_handshake_and_reliable_exchange() {
        let mut server = EnetServer::bind(0, 4, 48).expect("bind ephemeral ENet server");
        let port = server.local_port();
        assert_ne!(port, 0);

        let srv_thread = std::thread::spawn(move || {
            let mut connected_data = None;
            let mut received = None;
            for _ in 0..200 {
                if let Some(ev) = server.service(10).unwrap() {
                    match ev {
                        EnetEvent::Connect {
                            peer_id,
                            connect_data,
                            ..
                        } => {
                            connected_data = Some(connect_data);
                            server.send(peer_id, 0, b"SERVER-ACK", true).unwrap();
                        }
                        EnetEvent::Receive {
                            peer_id,
                            channel_id,
                            payload,
                            ..
                        } => {
                            received = Some((channel_id, payload));
                            server.disconnect_peer(peer_id, 0);
                            for _ in 0..20 {
                                let _ = server.service(5);
                            }
                            break;
                        }
                        _ => {}
                    }
                }
            }
            (connected_data, received)
        });

        let mut client = EnetServer::create_client(48).unwrap();
        let peer_id = client.connect_ipv4("127.0.0.1", port, 48, 0x1234_5678).unwrap();

        let mut saw_connect = false;
        let mut saw_server_ack = false;
        for _ in 0..200 {
            if let Some(ev) = client.service(10).unwrap() {
                match ev {
                    EnetEvent::Connect { .. } => {
                        saw_connect = true;
                        client.send(peer_id, 2, b"CLIENT-HELLO", true).unwrap();
                    }
                    EnetEvent::Receive { payload, .. } => {
                        if payload == b"SERVER-ACK" {
                            saw_server_ack = true;
                        }
                    }
                    EnetEvent::Disconnect { .. } => break,
                }
            }
            if saw_connect && saw_server_ack {
                // Keep servicing briefly to flush reliable ACKs
                for _ in 0..5 {
                    let _ = client.service(5);
                }
                break;
            }
        }

        let (connected_data, received) = srv_thread.join().unwrap();
        assert!(saw_connect);
        assert!(saw_server_ack);
        assert_eq!(connected_data, Some(0x1234_5678));
        assert_eq!(received, Some((2, b"CLIENT-HELLO".to_vec())));
    }
}
