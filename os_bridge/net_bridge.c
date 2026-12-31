/* Aware Official Standalone UDP Networking OS Bridge Implementation (Zone 1)
 *
 * Implements os_bridge/net.aware with zero third-party dependencies:
 *   - POSIX UDP sockets + poll() on Linux; Winsock2 + select() on Windows
 *   - Compact 16-byte big-endian wire header ("AWN1") supporting SYN/SYN_ACK/DATA_UNREL/DATA_REL/ACK/FIN
 *   - Fixed-capacity host table (16 hosts), peer table (64 peers/host), and ring buffers
 *   - Generation-tagged ABA-safe handles for both hosts and peers
 *   - Bounded payloads (max 1200 bytes) with strict validation of malformed/oversized packets
 *   - Reliable delivery with ACK + periodic retransmission + duplicate suppression
 */

#ifndef _WIN32
#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif
#endif

#include "net_bridge.h"

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
typedef SOCKET AwareSocket;
#define AWARE_INVALID_SOCKET INVALID_SOCKET
#else
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
typedef int AwareSocket;
#define AWARE_INVALID_SOCKET (-1)
#endif

/* Fixed capacities */
#define AWARE_NET_MAX_HOSTS 16
#define AWARE_NET_MAX_PEERS 64
#define AWARE_NET_MAX_CHANNELS 8
#define AWARE_NET_MAX_PAYLOAD 1200
#define AWARE_NET_HEADER_SIZE 16
#define AWARE_NET_MAX_WIRE_PACKET (AWARE_NET_HEADER_SIZE + AWARE_NET_MAX_PAYLOAD)
#define AWARE_NET_MAX_EVENTS 256
#define AWARE_NET_MAX_REL_OUT 32
#define AWARE_NET_RETRY_MS 50u
#define AWARE_NET_MAX_RETRIES 15u

/* Wire packet types */
#define AWARE_PKT_SYN 1u
#define AWARE_PKT_SYN_ACK 2u
#define AWARE_PKT_DATA_UNREL 3u
#define AWARE_PKT_DATA_REL 4u
#define AWARE_PKT_ACK 5u
#define AWARE_PKT_FIN 6u

/* Peer lifecycle states */
typedef enum {
    PEER_FREE = 0,
    PEER_CONNECTING = 1,
    PEER_CONNECTED = 2
} AwarePeerState;

typedef struct {
    bool active;
    uint8_t pkt_type;
    uint8_t channel;
    uint32_t seq;
    uint64_t next_send_ms;
    uint8_t retries;
    uint16_t payload_len;
    uint8_t payload[AWARE_NET_MAX_PAYLOAD];
} AwareRelEntry;

typedef struct {
    AwarePeerState state;
    uint32_t generation;
    struct sockaddr_in addr;
    uint32_t conn_id;
    uint32_t next_rel_seq;
    uint32_t next_unrel_seq;
    uint32_t highest_recv_rel_seq;
    uint64_t recv_rel_mask; /* Bit 0 corresponds to highest_recv_rel_seq */
    bool has_recv_rel;
    AwareRelEntry rel_out[AWARE_NET_MAX_REL_OUT];
} AwareNetPeer;

typedef struct {
    int64_t kind;
    int64_t peer_handle;
    int64_t channel;
    uint16_t payload_len;
    char payload[AWARE_NET_MAX_PAYLOAD + 1];
} AwareNetQueuedEvent;

typedef struct {
    AwareSocket sock;
    bool is_server;
    int max_peers;
    int channel_count;
    uint32_t next_peer_gen;
    AwareNetPeer peers[AWARE_NET_MAX_PEERS];
    AwareNetQueuedEvent events[AWARE_NET_MAX_EVENTS];
    uint32_t ev_head;
    uint32_t ev_tail;
    uint32_t ev_count;
} AwareNetHost;

typedef struct {
    bool active;
    uint32_t generation;
    AwareNetHost *host;
} AwareNetHostSlot;

static bool g_net_initialized = false;
static uint32_t g_net_next_host_gen = 1u;
static uint32_t g_net_next_conn_id = 0x41570001u;
static AwareNetHostSlot g_net_hosts[AWARE_NET_MAX_HOSTS];

/* Last polled event storage (valid until next aware_net_poll) */
static int64_t g_last_event_peer = -1;
static int64_t g_last_event_channel = 0;
static size_t g_last_event_payload_len = 0u;
static char g_last_event_payload[AWARE_NET_MAX_PAYLOAD + 1];

/* --- Platform Time & Socket Utilities --- */

static uint64_t net_now_ms(void) {
#ifdef _WIN32
    return (uint64_t)GetTickCount64();
#else
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0u;
    }
    return ((uint64_t)ts.tv_sec * 1000u) + ((uint64_t)ts.tv_nsec / 1000000u);
#endif
}

static void net_close_socket(AwareSocket sock) {
    if (sock == AWARE_INVALID_SOCKET) {
        return;
    }
#ifdef _WIN32
    closesocket(sock);
#else
    close(sock);
#endif
}

static bool net_set_nonblocking(AwareSocket sock) {
#ifdef _WIN32
    u_long mode = 1u;
    return ioctlsocket(sock, FIONBIO, &mode) == 0;
#else
    int flags = fcntl(sock, F_GETFL, 0);
    if (flags < 0) {
        return false;
    }
    return fcntl(sock, F_SETFL, flags | O_NONBLOCK) == 0;
#endif
}

static bool net_would_block(void) {
#ifdef _WIN32
    int err = WSAGetLastError();
    return err == WSAEWOULDBLOCK || err == WSAECONNRESET;
#else
    return errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR;
#endif
}

static void net_wait_readable(AwareSocket sock, int wait_ms) {
    if (wait_ms <= 0 || sock == AWARE_INVALID_SOCKET) {
        return;
    }
#ifdef _WIN32
    fd_set readfds;
    FD_ZERO(&readfds);
    FD_SET(sock, &readfds);
    struct timeval tv;
    tv.tv_sec = wait_ms / 1000;
    tv.tv_usec = (wait_ms % 1000) * 1000;
    (void)select(0, &readfds, NULL, NULL, &tv);
#else
    struct pollfd pfd;
    pfd.fd = sock;
    pfd.events = POLLIN;
    pfd.revents = 0;
    (void)poll(&pfd, 1, wait_ms);
#endif
}

static const char *net_cstr_copy(AwareString s, char *buf, size_t cap) {
    if (buf == NULL || cap == 0u) {
        return "";
    }
    if (s.ptr == NULL || s.len == 0u) {
        buf[0] = '\0';
        return buf;
    }
    size_t n = (s.len < cap - 1u) ? s.len : (cap - 1u);
    memcpy(buf, s.ptr, n);
    buf[n] = '\0';
    return buf;
}

static bool net_resolve_ipv4(const char *host_str, uint16_t port, struct sockaddr_in *out_addr) {
    memset(out_addr, 0, sizeof(*out_addr));
    out_addr->sin_family = AF_INET;
    out_addr->sin_port = htons(port);

    if (host_str == NULL || host_str[0] == '\0' || strcmp(host_str, "*") == 0
        || strcmp(host_str, "0.0.0.0") == 0) {
        out_addr->sin_addr.s_addr = htonl(INADDR_ANY);
        return true;
    }

    if (inet_pton(AF_INET, host_str, &out_addr->sin_addr) == 1) {
        return true;
    }

    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_DGRAM;

    struct addrinfo *res = NULL;
    if (getaddrinfo(host_str, NULL, &hints, &res) != 0 || res == NULL) {
        return false;
    }
    if (res->ai_addrlen >= sizeof(struct sockaddr_in)) {
        const struct sockaddr_in *sin = (const struct sockaddr_in *)res->ai_addr;
        out_addr->sin_addr = sin->sin_addr;
        freeaddrinfo(res);
        return true;
    }
    freeaddrinfo(res);
    return false;
}

static bool net_addr_equal(const struct sockaddr_in *a, const struct sockaddr_in *b) {
    return a->sin_family == b->sin_family
        && a->sin_port == b->sin_port
        && a->sin_addr.s_addr == b->sin_addr.s_addr;
}

/* --- ABA-Safe Handle Packing --- */

static int64_t pack_handle(uint32_t gen, int slot) {
    return (int64_t)(((uint64_t)gen << 8u) | (uint64_t)(slot & 0xFF));
}

static int unpack_handle(int64_t handle, int max_slots, uint32_t *out_gen) {
    if (handle < 0) {
        return -1;
    }
    int slot = (int)((uint64_t)handle & 0xFFu);
    uint32_t gen = (uint32_t)((uint64_t)handle >> 8u);
    if (slot < 0 || slot >= max_slots || gen == 0u) {
        return -1;
    }
    if (out_gen != NULL) {
        *out_gen = gen;
    }
    return slot;
}

static AwareNetHost *lookup_host(int64_t host_handle) {
    if (!g_net_initialized) {
        return NULL;
    }
    uint32_t gen = 0u;
    int slot = unpack_handle(host_handle, AWARE_NET_MAX_HOSTS, &gen);
    if (slot < 0) {
        return NULL;
    }
    if (!g_net_hosts[slot].active || g_net_hosts[slot].generation != gen) {
        return NULL;
    }
    return g_net_hosts[slot].host;
}

static AwareNetPeer *lookup_peer(AwareNetHost *host, int64_t peer_handle, int *out_slot) {
    if (host == NULL) {
        return NULL;
    }
    uint32_t gen = 0u;
    int slot = unpack_handle(peer_handle, host->max_peers, &gen);
    if (slot < 0) {
        return NULL;
    }
    AwareNetPeer *p = &host->peers[slot];
    if (p->state == PEER_FREE || p->generation != gen) {
        return NULL;
    }
    if (out_slot != NULL) {
        *out_slot = slot;
    }
    return p;
}

/* --- Wire Encoding / Decoding --- */

static void write_be16(uint8_t *dst, uint16_t v) {
    dst[0] = (uint8_t)((v >> 8u) & 0xFFu);
    dst[1] = (uint8_t)(v & 0xFFu);
}

static void write_be32(uint8_t *dst, uint32_t v) {
    dst[0] = (uint8_t)((v >> 24u) & 0xFFu);
    dst[1] = (uint8_t)((v >> 16u) & 0xFFu);
    dst[2] = (uint8_t)((v >> 8u) & 0xFFu);
    dst[3] = (uint8_t)(v & 0xFFu);
}

static uint16_t read_be16(const uint8_t *src) {
    return (uint16_t)(((uint16_t)src[0] << 8u) | (uint16_t)src[1]);
}

static uint32_t read_be32(const uint8_t *src) {
    return ((uint32_t)src[0] << 24u)
        | ((uint32_t)src[1] << 16u)
        | ((uint32_t)src[2] << 8u)
        | (uint32_t)src[3];
}

static bool net_send_wire(
    AwareSocket sock,
    const struct sockaddr_in *dst,
    uint8_t pkt_type,
    uint8_t channel,
    uint32_t seq,
    uint32_t conn_id,
    const uint8_t *payload,
    uint16_t payload_len
) {
    if (sock == AWARE_INVALID_SOCKET || dst == NULL || payload_len > AWARE_NET_MAX_PAYLOAD) {
        return false;
    }
    uint8_t wire[AWARE_NET_MAX_WIRE_PACKET];
    wire[0] = 'A';
    wire[1] = 'W';
    wire[2] = 'N';
    wire[3] = '1';
    wire[4] = pkt_type;
    wire[5] = channel;
    write_be16(&wire[6], payload_len);
    write_be32(&wire[8], seq);
    write_be32(&wire[12], conn_id);
    if (payload_len > 0u && payload != NULL) {
        memcpy(&wire[AWARE_NET_HEADER_SIZE], payload, payload_len);
    }

    size_t total = (size_t)AWARE_NET_HEADER_SIZE + (size_t)payload_len;
#ifdef _WIN32
    int sent = sendto(
        sock,
        (const char *)wire,
        (int)total,
        0,
        (const struct sockaddr *)dst,
        (int)sizeof(*dst)
    );
    return sent == (int)total;
#else
    ssize_t sent = sendto(
        sock,
        wire,
        total,
        0,
        (const struct sockaddr *)dst,
        (socklen_t)sizeof(*dst)
    );
    return sent == (ssize_t)total;
#endif
}

/* --- Event Queue Helpers --- */

static void net_push_event(
    AwareNetHost *host,
    int64_t kind,
    int64_t peer_handle,
    int64_t channel,
    const uint8_t *payload,
    uint16_t payload_len
) {
    if (host == NULL || host->ev_count >= AWARE_NET_MAX_EVENTS) {
        return;
    }
    AwareNetQueuedEvent *ev = &host->events[host->ev_tail];
    ev->kind = kind;
    ev->peer_handle = peer_handle;
    ev->channel = channel;
    if (payload_len > AWARE_NET_MAX_PAYLOAD) {
        payload_len = AWARE_NET_MAX_PAYLOAD;
    }
    ev->payload_len = payload_len;
    if (payload_len > 0u && payload != NULL) {
        memcpy(ev->payload, payload, payload_len);
    }
    ev->payload[payload_len] = '\0';

    host->ev_tail = (host->ev_tail + 1u) % AWARE_NET_MAX_EVENTS;
    host->ev_count += 1u;
}

static bool net_pop_event_to_last(AwareNetHost *host, int64_t *out_kind) {
    if (host == NULL || host->ev_count == 0u) {
        return false;
    }
    const AwareNetQueuedEvent *ev = &host->events[host->ev_head];
    *out_kind = ev->kind;
    g_last_event_peer = ev->peer_handle;
    g_last_event_channel = ev->channel;
    g_last_event_payload_len = (size_t)ev->payload_len;
    if (ev->payload_len > 0u) {
        memcpy(g_last_event_payload, ev->payload, ev->payload_len);
    }
    g_last_event_payload[ev->payload_len] = '\0';

    host->ev_head = (host->ev_head + 1u) % AWARE_NET_MAX_EVENTS;
    host->ev_count -= 1u;
    return true;
}

static void net_clear_last_event(void) {
    g_last_event_peer = -1;
    g_last_event_channel = 0;
    g_last_event_payload_len = 0u;
    g_last_event_payload[0] = '\0';
}

/* --- Reliable Queue & Duplicate Filtering --- */

static bool net_enqueue_reliable(
    AwareNetPeer *peer,
    uint8_t pkt_type,
    uint8_t channel,
    uint32_t seq,
    const uint8_t *payload,
    uint16_t payload_len,
    uint64_t now_ms
) {
    int free_idx = -1;
    for (int i = 0; i < AWARE_NET_MAX_REL_OUT; ++i) {
        if (!peer->rel_out[i].active) {
            free_idx = i;
            break;
        }
    }
    if (free_idx < 0) {
        return false;
    }
    AwareRelEntry *e = &peer->rel_out[free_idx];
    e->active = true;
    e->pkt_type = pkt_type;
    e->channel = channel;
    e->seq = seq;
    e->next_send_ms = now_ms + AWARE_NET_RETRY_MS;
    e->retries = 0u;
    e->payload_len = payload_len;
    if (payload_len > 0u && payload != NULL) {
        memcpy(e->payload, payload, payload_len);
    }
    return true;
}

static void net_ack_reliable(AwareNetPeer *peer, uint32_t seq) {
    for (int i = 0; i < AWARE_NET_MAX_REL_OUT; ++i) {
        if (peer->rel_out[i].active && peer->rel_out[i].seq == seq) {
            peer->rel_out[i].active = false;
        }
    }
}

/* Returns true if `seq` is new and recorded, false if duplicate/too old. */
static bool net_record_recv_rel_seq(AwareNetPeer *peer, uint32_t seq) {
    if (!peer->has_recv_rel) {
        peer->has_recv_rel = true;
        peer->highest_recv_rel_seq = seq;
        peer->recv_rel_mask = 1ull;
        return true;
    }
    int32_t diff = (int32_t)(seq - peer->highest_recv_rel_seq);
    if (diff == 0) {
        return false;
    }
    if (diff > 0) {
        uint32_t shift = (uint32_t)diff;
        if (shift >= 64u) {
            peer->recv_rel_mask = 1ull;
        } else {
            peer->recv_rel_mask = (peer->recv_rel_mask << shift) | 1ull;
        }
        peer->highest_recv_rel_seq = seq;
        return true;
    }
    uint32_t ago = (uint32_t)(-diff);
    if (ago >= 64u) {
        return false;
    }
    uint64_t bit = 1ull << ago;
    if ((peer->recv_rel_mask & bit) != 0ull) {
        return false;
    }
    peer->recv_rel_mask |= bit;
    return true;
}

static void net_free_peer_slot(AwareNetPeer *peer) {
    uint32_t prev_gen = peer->generation;
    memset(peer, 0, sizeof(*peer));
    peer->state = PEER_FREE;
    peer->generation = prev_gen;
}

static int net_find_peer_by_addr_conn(
    const AwareNetHost *host,
    const struct sockaddr_in *addr,
    uint32_t conn_id
) {
    for (int i = 0; i < host->max_peers; ++i) {
        const AwareNetPeer *p = &host->peers[i];
        if (p->state != PEER_FREE && p->conn_id == conn_id && net_addr_equal(&p->addr, addr)) {
            return i;
        }
    }
    return -1;
}

static int net_alloc_peer_slot(AwareNetHost *host, const struct sockaddr_in *addr, uint32_t conn_id) {
    for (int i = 0; i < host->max_peers; ++i) {
        if (host->peers[i].state == PEER_FREE) {
            AwareNetPeer *p = &host->peers[i];
            memset(p, 0, sizeof(*p));
            uint32_t gen = host->next_peer_gen++;
            if (gen == 0u) {
                gen = host->next_peer_gen++;
            }
            p->generation = gen;
            p->addr = *addr;
            p->conn_id = conn_id;
            p->next_rel_seq = 1u;
            p->next_unrel_seq = 1u;
            return i;
        }
    }
    return -1;
}

static void net_process_retransmits(AwareNetHost *host, uint64_t now_ms) {
    for (int i = 0; i < host->max_peers; ++i) {
        AwareNetPeer *p = &host->peers[i];
        if (p->state == PEER_FREE) {
            continue;
        }
        bool timed_out = false;
        for (int r = 0; r < AWARE_NET_MAX_REL_OUT; ++r) {
            AwareRelEntry *e = &p->rel_out[r];
            if (!e->active || now_ms < e->next_send_ms) {
                continue;
            }
            if (e->retries >= AWARE_NET_MAX_RETRIES) {
                timed_out = true;
                break;
            }
            (void)net_send_wire(
                host->sock,
                &p->addr,
                e->pkt_type,
                e->channel,
                e->seq,
                p->conn_id,
                e->payload,
                e->payload_len
            );
            e->retries += 1u;
            e->next_send_ms = now_ms + AWARE_NET_RETRY_MS;
        }
        if (timed_out) {
            int64_t ph = pack_handle(p->generation, i);
            net_push_event(host, AWARE_NET_EVENT_DISCONNECT, ph, 0, NULL, 0u);
            net_free_peer_slot(p);
        }
    }
}

static void net_drain_socket(AwareNetHost *host) {
    uint8_t buf[AWARE_NET_MAX_WIRE_PACKET + 64];
    for (int iter = 0; iter < 128; ++iter) {
        struct sockaddr_in from;
        memset(&from, 0, sizeof(from));
#ifdef _WIN32
        int from_len = (int)sizeof(from);
        int n = recvfrom(
            host->sock,
            (char *)buf,
            (int)sizeof(buf),
            0,
            (struct sockaddr *)&from,
            &from_len
        );
        if (n < 0) {
            if (net_would_block()) {
                break;
            }
            break;
        }
        size_t pkt_len = (size_t)n;
#else
        socklen_t from_len = (socklen_t)sizeof(from);
        ssize_t n = recvfrom(
            host->sock,
            buf,
            sizeof(buf),
            0,
            (struct sockaddr *)&from,
            &from_len
        );
        if (n < 0) {
            if (net_would_block()) {
                break;
            }
            break;
        }
        size_t pkt_len = (size_t)n;
#endif
        /* Strict packet validation: drop malformed or oversized packets safely */
        if (pkt_len < AWARE_NET_HEADER_SIZE || pkt_len > AWARE_NET_MAX_WIRE_PACKET) {
            continue;
        }
        if (buf[0] != 'A' || buf[1] != 'W' || buf[2] != 'N' || buf[3] != '1') {
            continue;
        }
        uint8_t pkt_type = buf[4];
        uint8_t channel = buf[5];
        uint16_t payload_len = read_be16(&buf[6]);
        uint32_t seq = read_be32(&buf[8]);
        uint32_t conn_id = read_be32(&buf[12]);

        if (payload_len > AWARE_NET_MAX_PAYLOAD
            || (size_t)AWARE_NET_HEADER_SIZE + (size_t)payload_len != pkt_len) {
            continue;
        }
        if ((int)channel >= host->channel_count && pkt_type != AWARE_PKT_SYN
            && pkt_type != AWARE_PKT_SYN_ACK && pkt_type != AWARE_PKT_ACK
            && pkt_type != AWARE_PKT_FIN) {
            continue;
        }

        const uint8_t *payload = &buf[AWARE_NET_HEADER_SIZE];
        int pslot = net_find_peer_by_addr_conn(host, &from, conn_id);

        switch (pkt_type) {
            case AWARE_PKT_SYN: {
                if (!host->is_server) {
                    break;
                }
                if (pslot >= 0) {
                    /* Retransmitted SYN: reply SYN_ACK without duplicating CONNECT */
                    (void)net_send_wire(
                        host->sock, &from, AWARE_PKT_SYN_ACK, 0u, seq, conn_id, NULL, 0u
                    );
                    break;
                }
                int new_slot = net_alloc_peer_slot(host, &from, conn_id);
                if (new_slot < 0) {
                    break;
                }
                AwareNetPeer *p = &host->peers[new_slot];
                p->state = PEER_CONNECTED;
                (void)net_send_wire(
                    host->sock, &from, AWARE_PKT_SYN_ACK, 0u, seq, conn_id, NULL, 0u
                );
                int64_t ph = pack_handle(p->generation, new_slot);
                net_push_event(host, AWARE_NET_EVENT_CONNECT, ph, 0, NULL, 0u);
                break;
            }
            case AWARE_PKT_SYN_ACK: {
                if (pslot < 0) {
                    break;
                }
                AwareNetPeer *p = &host->peers[pslot];
                net_ack_reliable(p, seq);
                if (p->state == PEER_CONNECTING) {
                    p->state = PEER_CONNECTED;
                    int64_t ph = pack_handle(p->generation, pslot);
                    net_push_event(host, AWARE_NET_EVENT_CONNECT, ph, 0, NULL, 0u);
                }
                break;
            }
            case AWARE_PKT_DATA_UNREL: {
                if (pslot < 0) {
                    break;
                }
                AwareNetPeer *p = &host->peers[pslot];
                if (p->state != PEER_CONNECTED) {
                    break;
                }
                int64_t ph = pack_handle(p->generation, pslot);
                net_push_event(host, AWARE_NET_EVENT_RECEIVE, ph, (int64_t)channel, payload, payload_len);
                break;
            }
            case AWARE_PKT_DATA_REL: {
                if (pslot < 0) {
                    break;
                }
                AwareNetPeer *p = &host->peers[pslot];
                if (p->state != PEER_CONNECTED) {
                    break;
                }
                (void)net_send_wire(
                    host->sock, &p->addr, AWARE_PKT_ACK, channel, seq, conn_id, NULL, 0u
                );
                if (net_record_recv_rel_seq(p, seq)) {
                    int64_t ph = pack_handle(p->generation, pslot);
                    net_push_event(
                        host, AWARE_NET_EVENT_RECEIVE, ph, (int64_t)channel, payload, payload_len
                    );
                }
                break;
            }
            case AWARE_PKT_ACK: {
                if (pslot < 0) {
                    break;
                }
                net_ack_reliable(&host->peers[pslot], seq);
                break;
            }
            case AWARE_PKT_FIN: {
                if (pslot < 0) {
                    break;
                }
                AwareNetPeer *p = &host->peers[pslot];
                (void)net_send_wire(
                    host->sock, &p->addr, AWARE_PKT_ACK, 0u, seq, conn_id, NULL, 0u
                );
                int64_t ph = pack_handle(p->generation, pslot);
                net_push_event(host, AWARE_NET_EVENT_DISCONNECT, ph, 0, NULL, 0u);
                net_free_peer_slot(p);
                break;
            }
            default:
                break;
        }
    }
}

static bool net_send_to_peer_internal(
    AwareNetHost *host,
    AwareNetPeer *peer,
    int64_t channel,
    bool reliable,
    AwareString payload
) {
    if (host == NULL || peer == NULL || peer->state != PEER_CONNECTED) {
        return false;
    }
    if (channel < 0 || channel >= host->channel_count) {
        return false;
    }
    if (payload.len > AWARE_NET_MAX_PAYLOAD) {
        return false;
    }
    const uint8_t *bytes = (payload.len > 0u) ? (const uint8_t *)payload.ptr : NULL;
    uint16_t plen = (uint16_t)payload.len;
    if (reliable) {
        uint32_t seq = peer->next_rel_seq++;
        if (seq == 0u) {
            seq = peer->next_rel_seq++;
        }
        uint64_t now = net_now_ms();
        if (!net_enqueue_reliable(peer, AWARE_PKT_DATA_REL, (uint8_t)channel, seq, bytes, plen, now)) {
            return false;
        }
        (void)net_send_wire(
            host->sock,
            &peer->addr,
            AWARE_PKT_DATA_REL,
            (uint8_t)channel,
            seq,
            peer->conn_id,
            bytes,
            plen
        );
        return true;
    }

    uint32_t seq = peer->next_unrel_seq++;
    return net_send_wire(
        host->sock,
        &peer->addr,
        AWARE_PKT_DATA_UNREL,
        (uint8_t)channel,
        seq,
        peer->conn_id,
        bytes,
        plen
    );
}

static int64_t net_create_host_internal(
    const char *bind_ip,
    int64_t port,
    int64_t max_peers,
    int64_t channels,
    bool is_server
) {
    if (!g_net_initialized) {
        return -1;
    }
    if (port < 0 || port > 65535) {
        return -1;
    }
    if (max_peers <= 0) {
        return -1;
    }
    if (max_peers > AWARE_NET_MAX_PEERS) {
        max_peers = AWARE_NET_MAX_PEERS;
    }
    if (channels <= 0) {
        channels = 1;
    }
    if (channels > AWARE_NET_MAX_CHANNELS) {
        channels = AWARE_NET_MAX_CHANNELS;
    }

    int free_slot = -1;
    for (int i = 0; i < AWARE_NET_MAX_HOSTS; ++i) {
        if (!g_net_hosts[i].active) {
            free_slot = i;
            break;
        }
    }
    if (free_slot < 0) {
        return -1;
    }

    struct sockaddr_in bind_addr;
    if (!net_resolve_ipv4(bind_ip, (uint16_t)port, &bind_addr)) {
        return -1;
    }

    AwareSocket sock = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    if (sock == AWARE_INVALID_SOCKET) {
        return -1;
    }

    if (is_server) {
        int reuse = 1;
#ifdef _WIN32
        (void)setsockopt(sock, SOL_SOCKET, SO_REUSEADDR, (const char *)&reuse, (int)sizeof(reuse));
#else
        (void)setsockopt(sock, SOL_SOCKET, SO_REUSEADDR, &reuse, (socklen_t)sizeof(reuse));
#endif
    }

    if (!net_set_nonblocking(sock)) {
        net_close_socket(sock);
        return -1;
    }

    if (bind(sock, (const struct sockaddr *)&bind_addr, (socklen_t)sizeof(bind_addr)) != 0) {
        net_close_socket(sock);
        return -1;
    }

    AwareNetHost *host = (AwareNetHost *)calloc(1u, sizeof(AwareNetHost));
    if (host == NULL) {
        net_close_socket(sock);
        return -1;
    }
    host->sock = sock;
    host->is_server = is_server;
    host->max_peers = (int)max_peers;
    host->channel_count = (int)channels;
    host->next_peer_gen = 1u;

    uint32_t gen = g_net_next_host_gen++;
    if (gen == 0u) {
        gen = g_net_next_host_gen++;
    }
    g_net_hosts[free_slot].active = true;
    g_net_hosts[free_slot].generation = gen;
    g_net_hosts[free_slot].host = host;

    return pack_handle(gen, free_slot);
}

/* --- Public Zone 1 C-FFI Functions --- */

bool aware_net_init(void) {
    if (g_net_initialized) {
        return true;
    }
#ifdef _WIN32
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) {
        return false;
    }
#endif
    memset(g_net_hosts, 0, sizeof(g_net_hosts));
    net_clear_last_event();
    g_net_initialized = true;
    return true;
}

void aware_net_shutdown(void) {
    if (!g_net_initialized) {
        return;
    }
    for (int i = 0; i < AWARE_NET_MAX_HOSTS; ++i) {
        if (g_net_hosts[i].active && g_net_hosts[i].host != NULL) {
            net_close_socket(g_net_hosts[i].host->sock);
            free(g_net_hosts[i].host);
        }
        g_net_hosts[i].active = false;
        g_net_hosts[i].host = NULL;
    }
    net_clear_last_event();
    g_net_initialized = false;
#ifdef _WIN32
    WSACleanup();
#endif
}

int64_t aware_net_host_create(
    AwareString bind_ip,
    int64_t port,
    int64_t max_clients,
    int64_t channels
) {
    char ip_buf[256];
    const char *ip_str = net_cstr_copy(bind_ip, ip_buf, sizeof(ip_buf));
    return net_create_host_internal(ip_str, port, max_clients, channels, true);
}

int64_t aware_net_client_create(int64_t channels) {
    return net_create_host_internal("0.0.0.0", 0, AWARE_NET_MAX_PEERS, channels, false);
}

int64_t aware_net_connect(
    int64_t client_handle,
    AwareString address,
    int64_t port,
    int64_t channels
) {
    (void)channels;
    AwareNetHost *host = lookup_host(client_handle);
    if (host == NULL || port <= 0 || port > 65535) {
        return -1;
    }

    char addr_buf[256];
    const char *addr_str = net_cstr_copy(address, addr_buf, sizeof(addr_buf));
    if (addr_str[0] == '\0') {
        return -1;
    }

    struct sockaddr_in remote;
    if (!net_resolve_ipv4(addr_str, (uint16_t)port, &remote)) {
        return -1;
    }

    uint32_t conn_id = g_net_next_conn_id++;
    if (conn_id == 0u) {
        conn_id = g_net_next_conn_id++;
    }

    int slot = net_alloc_peer_slot(host, &remote, conn_id);
    if (slot < 0) {
        return -1;
    }
    AwareNetPeer *p = &host->peers[slot];
    p->state = PEER_CONNECTING;

    uint32_t syn_seq = p->next_rel_seq++;
    uint64_t now = net_now_ms();
    if (!net_enqueue_reliable(p, AWARE_PKT_SYN, 0u, syn_seq, NULL, 0u, now)) {
        net_free_peer_slot(p);
        return -1;
    }
    (void)net_send_wire(host->sock, &p->addr, AWARE_PKT_SYN, 0u, syn_seq, p->conn_id, NULL, 0u);

    return pack_handle(p->generation, slot);
}

void aware_net_disconnect(int64_t host_handle, int64_t peer_handle) {
    AwareNetHost *host = lookup_host(host_handle);
    if (host == NULL) {
        return;
    }
    int slot = -1;
    AwareNetPeer *p = lookup_peer(host, peer_handle, &slot);
    if (p == NULL) {
        return;
    }
    uint32_t fin_seq = p->next_rel_seq++;
    (void)net_send_wire(host->sock, &p->addr, AWARE_PKT_FIN, 0u, fin_seq, p->conn_id, NULL, 0u);
    net_push_event(host, AWARE_NET_EVENT_DISCONNECT, peer_handle, 0, NULL, 0u);
    net_free_peer_slot(p);
}

void aware_net_host_destroy(int64_t host_handle) {
    if (!g_net_initialized) {
        return;
    }
    uint32_t gen = 0u;
    int slot = unpack_handle(host_handle, AWARE_NET_MAX_HOSTS, &gen);
    if (slot < 0) {
        return;
    }
    if (!g_net_hosts[slot].active || g_net_hosts[slot].generation != gen) {
        return;
    }
    if (g_net_hosts[slot].host != NULL) {
        net_close_socket(g_net_hosts[slot].host->sock);
        free(g_net_hosts[slot].host);
        g_net_hosts[slot].host = NULL;
    }
    g_net_hosts[slot].active = false;
}

bool aware_net_send(
    int64_t host_handle,
    int64_t peer_handle,
    int64_t channel,
    bool reliable,
    AwareString payload
) {
    AwareNetHost *host = lookup_host(host_handle);
    if (host == NULL) {
        return false;
    }
    AwareNetPeer *peer = lookup_peer(host, peer_handle, NULL);
    if (peer == NULL) {
        return false;
    }
    return net_send_to_peer_internal(host, peer, channel, reliable, payload);
}

void aware_net_broadcast(
    int64_t host_handle,
    int64_t channel,
    bool reliable,
    AwareString payload
) {
    AwareNetHost *host = lookup_host(host_handle);
    if (host == NULL) {
        return;
    }
    if (channel < 0 || channel >= host->channel_count || payload.len > AWARE_NET_MAX_PAYLOAD) {
        return;
    }
    for (int i = 0; i < host->max_peers; ++i) {
        AwareNetPeer *p = &host->peers[i];
        if (p->state == PEER_CONNECTED) {
            (void)net_send_to_peer_internal(host, p, channel, reliable, payload);
        }
    }
}

int64_t aware_net_poll(int64_t host_handle, int64_t timeout_ms) {
    net_clear_last_event();
    AwareNetHost *host = lookup_host(host_handle);
    if (host == NULL) {
        return AWARE_NET_EVENT_NONE;
    }
    if (timeout_ms < 0) {
        timeout_ms = 0;
    }
    if (timeout_ms > 60000) {
        timeout_ms = 60000;
    }

    uint64_t start_ms = net_now_ms();
    uint64_t deadline_ms = start_ms + (uint64_t)timeout_ms;

    for (;;) {
        uint64_t now = net_now_ms();
        net_process_retransmits(host, now);
        net_drain_socket(host);

        int64_t kind = AWARE_NET_EVENT_NONE;
        if (net_pop_event_to_last(host, &kind)) {
            return kind;
        }

        if (timeout_ms == 0) {
            return AWARE_NET_EVENT_NONE;
        }
        now = net_now_ms();
        if (now >= deadline_ms) {
            return AWARE_NET_EVENT_NONE;
        }
        uint64_t rem = deadline_ms - now;
        int slice = (rem > (uint64_t)AWARE_NET_RETRY_MS) ? (int)AWARE_NET_RETRY_MS : (int)rem;
        if (slice < 1) {
            slice = 1;
        }
        net_wait_readable(host->sock, slice);
    }
}

int64_t aware_net_event_peer(void) {
    return g_last_event_peer;
}

int64_t aware_net_event_channel(void) {
    return g_last_event_channel;
}

AwareString aware_net_event_payload(void) {
    AwareString s;
    s.ptr = g_last_event_payload;
    s.len = g_last_event_payload_len;
    return s;
}
