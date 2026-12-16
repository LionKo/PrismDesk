#include <stdint.h>
#include <string.h>
#include "enet/enet.h"

typedef struct PdEnetEvent {
    int32_t event_type;    /* 0=None, 1=Connect, 2=Disconnect, 3=Receive */
    uint32_t peer_id;      /* 1-based peer index */
    uint8_t channel_id;
    uint8_t _pad[3];
    uint32_t connect_data;
    uint32_t peer_ipv4_be; /* network-order IPv4 address when AF_INET */
    uint16_t peer_port;    /* host-order UDP port */
    uint16_t _pad2;
    const uint8_t* data;
    uint32_t data_len;
    void* raw_packet;      /* ENetPacket* owned until pd_enet_event_free */
} PdEnetEvent;

int32_t pd_enet_initialize(void) {
    return (int32_t)enet_initialize();
}

ENetHost* pd_enet_server_create(
    uint16_t port,
    uint32_t max_peers,
    uint32_t max_channels,
    uint16_t* out_bound_port
) {
    ENetAddress addr;
    struct sockaddr_in sin;

    memset(&addr, 0, sizeof(addr));
    memset(&sin, 0, sizeof(sin));
    sin.sin_family = AF_INET;
    sin.sin_addr.s_addr = INADDR_ANY;
    sin.sin_port = htons(port);

    enet_address_set_address(&addr, (struct sockaddr*)&sin, (socklen_t)sizeof(sin));
    enet_address_set_port(&addr, port);

    ENetHost* host = enet_host_create(
        AF_INET,
        &addr,
        (size_t)max_peers,
        (size_t)max_channels,
        0,
        0
    );
    if (host == NULL) {
        return NULL;
    }

    if (out_bound_port != NULL) {
        if (host->address.address.ss_family == AF_INET) {
            const struct sockaddr_in* bound = (const struct sockaddr_in*)&host->address.address;
            *out_bound_port = ntohs(bound->sin_port);
        } else {
            *out_bound_port = port;
        }
    }
    return host;
}

ENetHost* pd_enet_client_create(uint32_t max_channels) {
    return enet_host_create(AF_INET, NULL, 1, (size_t)max_channels, 0, 0);
}

uint32_t pd_enet_client_connect_ipv4(
    ENetHost* host,
    const char* ip,
    uint16_t port,
    uint32_t channels,
    uint32_t connect_data
) {
    if (host == NULL || ip == NULL) {
        return 0;
    }
    ENetAddress addr;
    struct sockaddr_in sin;
    memset(&addr, 0, sizeof(addr));
    memset(&sin, 0, sizeof(sin));
    sin.sin_family = AF_INET;
    sin.sin_port = htons(port);
    if (inet_pton(AF_INET, ip, &sin.sin_addr) != 1) {
        return 0;
    }
    enet_address_set_address(&addr, (struct sockaddr*)&sin, (socklen_t)sizeof(sin));
    enet_address_set_port(&addr, port);

    ENetPeer* peer = enet_host_connect(host, &addr, (size_t)channels, connect_data);
    if (peer == NULL) {
        return 0;
    }
    return (uint32_t)(peer->incomingPeerID) + 1u;
}

int32_t pd_enet_host_service(ENetHost* host, uint32_t timeout_ms, PdEnetEvent* out_event) {
    if (host == NULL || out_event == NULL) {
        return -1;
    }
    memset(out_event, 0, sizeof(*out_event));

    ENetEvent ev;
    memset(&ev, 0, sizeof(ev));
    int rc = enet_host_service(host, &ev, (enet_uint32)timeout_ms);
    if (rc <= 0) {
        return (int32_t)rc;
    }

    out_event->event_type = (int32_t)ev.type;
    out_event->channel_id = ev.channelID;
    out_event->connect_data = ev.data;

    if (ev.peer != NULL) {
        out_event->peer_id = (uint32_t)(ev.peer->incomingPeerID) + 1u;
        if (ev.peer->address.address.ss_family == AF_INET) {
            const struct sockaddr_in* sin = (const struct sockaddr_in*)&ev.peer->address.address;
            out_event->peer_ipv4_be = sin->sin_addr.s_addr;
            out_event->peer_port = ntohs(sin->sin_port);
        }
    }

    if (ev.type == ENET_EVENT_TYPE_RECEIVE && ev.packet != NULL) {
        out_event->data = ev.packet->data;
        out_event->data_len = (uint32_t)ev.packet->dataLength;
        out_event->raw_packet = ev.packet;
    }

    return 1;
}

void pd_enet_event_free(PdEnetEvent* ev) {
    if (ev != NULL && ev->raw_packet != NULL) {
        enet_packet_destroy((ENetPacket*)ev->raw_packet);
        ev->raw_packet = NULL;
        ev->data = NULL;
        ev->data_len = 0;
    }
}

int32_t pd_enet_peer_send(
    ENetHost* host,
    uint32_t peer_id,
    uint8_t channel_id,
    const uint8_t* data,
    uint32_t len,
    int32_t reliable
) {
    if (host == NULL || peer_id == 0 || (size_t)(peer_id - 1u) >= host->peerCount) {
        return -1;
    }
    ENetPeer* peer = &host->peers[peer_id - 1u];
    if (peer->state != ENET_PEER_STATE_CONNECTED) {
        return -2;
    }
    uint8_t ch = channel_id;
    if ((size_t)ch >= peer->channelCount) {
        ch = 0;
    }
    enet_uint32 flags = reliable ? ENET_PACKET_FLAG_RELIABLE : 0;
    ENetPacket* pkt = enet_packet_create(data, (size_t)len, flags);
    if (pkt == NULL) {
        return -3;
    }
    int rc = enet_peer_send(peer, ch, pkt);
    if (rc < 0) {
        enet_packet_destroy(pkt);
        return (int32_t)rc;
    }
    enet_host_flush(host);
    return 0;
}

void pd_enet_host_flush(ENetHost* host) {
    if (host != NULL) {
        enet_host_flush(host);
    }
}

void pd_enet_peer_disconnect(ENetHost* host, uint32_t peer_id, uint32_t data) {
    if (host == NULL || peer_id == 0 || (size_t)(peer_id - 1u) >= host->peerCount) {
        return;
    }
    ENetPeer* peer = &host->peers[peer_id - 1u];
    enet_peer_disconnect_later(peer, data);
    enet_host_flush(host);
}

uint32_t pd_enet_peer_rtt_ms(ENetHost* host, uint32_t peer_id) {
    if (host == NULL || peer_id == 0 || (size_t)(peer_id - 1u) >= host->peerCount) {
        return 0;
    }
    ENetPeer* peer = &host->peers[peer_id - 1u];
    if (peer->state != ENET_PEER_STATE_CONNECTED) {
        return 0;
    }
    if (peer->lastRoundTripTime > 0) {
        return (uint32_t)peer->lastRoundTripTime;
    }
    return (uint32_t)peer->roundTripTime;
}

void pd_enet_host_destroy(ENetHost* host) {
    if (host != NULL) {
        enet_host_destroy(host);
    }
}
