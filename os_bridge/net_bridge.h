/* Aware Official Standalone UDP Networking OS Bridge Header (Zone 1)
 *
 * Self-contained C11 reliable/unreliable multi-channel UDP bridge (ENet-style semantics)
 * backed by POSIX sockets on Linux and Winsock2 on Windows (zero external libraries).
 * Fixed-capacity host and peer tables with ABA-safe handles and bounded payloads.
 */
#ifndef AWARE_NET_BRIDGE_H
#define AWARE_NET_BRIDGE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifndef AWARE_STRING_DEFINED
#define AWARE_STRING_DEFINED
typedef struct {
    const char *ptr;
    size_t len;
} AwareString;
#endif

/* Event kinds returned by aware_net_poll */
#define AWARE_NET_EVENT_NONE 0
#define AWARE_NET_EVENT_CONNECT 1
#define AWARE_NET_EVENT_DISCONNECT 2
#define AWARE_NET_EVENT_RECEIVE 3

/* Lifecycle */
bool aware_net_init(void);
void aware_net_shutdown(void);

/* Host & Connection Management (ABA-safe handles >= 0, or -1 on error) */
int64_t aware_net_host_create(AwareString bind_ip, int64_t port, int64_t max_clients, int64_t channels);
int64_t aware_net_client_create(int64_t channels);
int64_t aware_net_connect(int64_t client_handle, AwareString address, int64_t port, int64_t channels);
void aware_net_disconnect(int64_t host_handle, int64_t peer_handle);
void aware_net_host_destroy(int64_t host_handle);

/* Messaging */
bool aware_net_send(int64_t host_handle, int64_t peer_handle, int64_t channel, bool reliable, AwareString payload);
void aware_net_broadcast(int64_t host_handle, int64_t channel, bool reliable, AwareString payload);

/* Polling & Last-Event Field Accessors (valid until next aware_net_poll call) */
int64_t aware_net_poll(int64_t host_handle, int64_t timeout_ms);
int64_t aware_net_event_peer(void);
int64_t aware_net_event_channel(void);
AwareString aware_net_event_payload(void);

#endif /* AWARE_NET_BRIDGE_H */
