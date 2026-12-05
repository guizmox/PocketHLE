/* IPv4 frame adapter for the isolated PocketHLE networking probe. */
#define _POSIX_C_SOURCE 200809L
#include <arpa/inet.h>
#include <errno.h>
#include <poll.h>
#include <slirp/libslirp.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

enum { FRAME_CAPACITY = 1518, RECEIVE_QUEUE = 32, POLL_CAPACITY = 512 };

typedef struct {
    size_t size;
    unsigned char bytes[FRAME_CAPACITY];
} Frame;

typedef struct {
    Slirp *slirp;
    Frame received[RECEIVE_QUEUE];
    size_t head;
    size_t queued;
    uint64_t dropped;
    struct pollfd pollfds[POLL_CAPACITY];
    size_t poll_count;
    bool poll_overflow;
} Nat;

static slirp_ssize_t receive_frame(const void *data, size_t len, void *opaque)
{
    Nat *nat = opaque;
    if (len < 14 || len > FRAME_CAPACITY || nat->queued == RECEIVE_QUEUE) {
        ++nat->dropped;
        return (slirp_ssize_t)len;
    }
    const size_t slot = (nat->head + nat->queued) % RECEIVE_QUEUE;
    nat->received[slot].size = len;
    memcpy(nat->received[slot].bytes, data, len);
    ++nat->queued;
    return (slirp_ssize_t)len;
}

static int64_t clock_ns(void *opaque)
{
    (void)opaque;
    struct timespec time;
    if (clock_gettime(CLOCK_MONOTONIC, &time) != 0) {
        return 0;
    }
    return (int64_t)time.tv_sec * INT64_C(1000000000) + time.tv_nsec;
}

static void poll_registration(int fd, void *opaque)
{
    /* The poll set is reconstructed on each call to slirp_pollfds_fill. */
    (void)fd;
    (void)opaque;
}

static void notify(void *opaque)
{
    /* The owner performs input and polling on the same thread. */
    (void)opaque;
}

static void guest_error(const char *message, void *opaque)
{
    (void)message;
    (void)opaque;
}

Nat *nat_ipv4_new(bool host_loopback)
{
    static const SlirpCb callbacks = {
        .send_packet = receive_frame,
        .guest_error = guest_error,
        .clock_get_ns = clock_ns,
        .register_poll_fd = poll_registration,
        .unregister_poll_fd = poll_registration,
        .notify = notify,
    };
    SlirpConfig config = {
        .version = 4,
        .in_enabled = true,
        .disable_host_loopback = !host_loopback,
        .if_mtu = 1500,
        .if_mru = 1500,
    };
    if (inet_pton(AF_INET, "10.0.2.0", &config.vnetwork) != 1 ||
        inet_pton(AF_INET, "255.255.255.0", &config.vnetmask) != 1 ||
        inet_pton(AF_INET, "10.0.2.2", &config.vhost) != 1 ||
        inet_pton(AF_INET, "10.0.2.3", &config.vnameserver) != 1 ||
        inet_pton(AF_INET, "10.0.2.15", &config.vdhcp_start) != 1) {
        return NULL;
    }
    Nat *nat = calloc(1, sizeof(*nat));
    if (nat == NULL) {
        return NULL;
    }
    nat->slirp = slirp_new(&config, &callbacks, nat);
    if (nat->slirp == NULL) {
        free(nat);
        return NULL;
    }
    return nat;
}

void nat_free(Nat *nat)
{
    if (nat != NULL) {
        slirp_cleanup(nat->slirp);
        free(nat);
    }
}

int nat_state_version(void)
{
    return slirp_state_version();
}

int nat_state_save(Nat *nat, SlirpWriteCb write_cb, void *opaque)
{
    return slirp_state_save(nat->slirp, write_cb, opaque);
}

int nat_state_load(Nat *nat, int version, SlirpReadCb read_cb, void *opaque)
{
    return slirp_state_load(nat->slirp, version, read_cb, opaque);
}

bool nat_send(Nat *nat, const void *frame, size_t size)
{
    if (frame == NULL || size < 14 || size > FRAME_CAPACITY) {
        return false;
    }
    slirp_input(nat->slirp, frame, (int)size);
    return true;
}

/* Return the length of one frame, zero when empty, or -1 for a short buffer.
 * A short buffer leaves the frame queued.
 */
int nat_receive(Nat *nat, void *out, size_t capacity)
{
    if (nat->queued == 0) {
        return 0;
    }
    const Frame *frame = &nat->received[nat->head];
    if (out == NULL || frame->size > capacity) {
        return -1;
    }
    memcpy(out, frame->bytes, frame->size);
    nat->head = (nat->head + 1) % RECEIVE_QUEUE;
    --nat->queued;
    return (int)frame->size;
}

static int add_poll(int fd, int events, void *opaque)
{
    Nat *nat = opaque;
    if (nat->poll_count == POLL_CAPACITY) {
        nat->poll_overflow = true;
        return -1;
    }
    short mask = 0;
    if (events & SLIRP_POLL_IN) mask |= POLLIN;
    if (events & SLIRP_POLL_OUT) mask |= POLLOUT;
    if (events & SLIRP_POLL_PRI) mask |= POLLPRI;
    const int index = (int)nat->poll_count++;
    nat->pollfds[index] = (struct pollfd){ .fd = fd, .events = mask };
    return index;
}

static int get_revents(int index, void *opaque)
{
    const Nat *nat = opaque;
    if (index < 0 || (size_t)index >= nat->poll_count) return SLIRP_POLL_ERR;
    const short mask = nat->pollfds[index].revents;
    int events = 0;
    if (mask & POLLIN) events |= SLIRP_POLL_IN;
    if (mask & POLLOUT) events |= SLIRP_POLL_OUT;
    if (mask & POLLPRI) events |= SLIRP_POLL_PRI;
    if (mask & (POLLERR | POLLNVAL)) events |= SLIRP_POLL_ERR;
    if (mask & POLLHUP) events |= SLIRP_POLL_HUP;
    return events;
}

/* A nonblocking service step. The emulator retains ownership of its scheduler. */
int nat_poll(Nat *nat)
{
    uint32_t timeout = 0;
    nat->poll_count = 0;
    nat->poll_overflow = false;
    slirp_pollfds_fill(nat->slirp, &timeout, add_poll, nat);
    if (nat->poll_overflow) {
        slirp_pollfds_poll(nat->slirp, 1, get_revents, nat);
        return -1;
    }
    const int result = poll(nat->pollfds, nat->poll_count, 0);
    const int status = result < 0 && errno == EINTR ? 0 : result;
    slirp_pollfds_poll(nat->slirp, result < 0, get_revents, nat);
    return status;
}
