"""Loopback-only ARP, DHCP, UDP and TCP checks for the native frame backend."""
import ctypes as C
from pathlib import Path
import socket
import struct
import time

api = C.CDLL(str(Path(__file__).with_name("libpocket-nat-probe.so")))
state_io = C.CFUNCTYPE(C.c_ssize_t, C.c_void_p, C.c_size_t, C.c_void_p)
signatures = {
    "nat_ipv4_new": ([C.c_bool], C.c_void_p),
    "nat_free": ([C.c_void_p], None),
    "nat_send": ([C.c_void_p, C.c_void_p, C.c_size_t], C.c_bool),
    "nat_receive": ([C.c_void_p, C.c_void_p, C.c_size_t], C.c_int),
    "nat_poll": ([C.c_void_p], C.c_int),
    "nat_state_version": ([], C.c_int),
    "nat_state_save": ([C.c_void_p, state_io, C.c_void_p], C.c_int),
    "nat_state_load": ([C.c_void_p, C.c_int, state_io, C.c_void_p], C.c_int),
}
for name, (arguments, result) in signatures.items():
    call = getattr(api, name)
    call.argtypes = arguments
    call.restype = result

GUEST_MAC = bytes.fromhex("02504f434b01")
GUEST_IP = socket.inet_aton("10.0.2.15")
GATEWAY = socket.inet_aton("10.0.2.2")
BROADCAST = b"\xff" * 6
ANY_IP = bytes(4)
ALL_IP = b"\xff" * 4


def checksum(data):
    data = data + bytes(len(data) % 2)
    result = sum(struct.unpack(f"!{len(data) // 2}H", data))
    while result >> 16:
        result = (result & 0xFFFF) + (result >> 16)
    return ~result & 0xFFFF


def ethernet(destination, ethertype, payload, source_mac=None):
    source_mac = GUEST_MAC if source_mac is None else source_mac
    return (destination + source_mac + struct.pack("!H", ethertype) + payload).ljust(60, b"\0")


def ipv4(destination, proto, payload, source=GUEST_IP, target=GATEWAY, source_mac=None):
    prefix = struct.pack("!BBHHHBBH4s4s", 0x45, 0, 20 + len(payload), 1, 0, 64, proto, 0, source, target)
    ip = prefix[:10] + struct.pack("!H", checksum(prefix)) + prefix[12:]
    return ethernet(destination, 0x0800, ip + payload, source_mac)


def udp(source_port, destination_port, payload):
    return struct.pack("!HHHH", source_port, destination_port, 8 + len(payload), 0) + payload


def tcp(source_port, destination_port, seq, ack, flags, payload=b""):
    header = struct.pack("!HHIIBBHHH", source_port, destination_port, seq, ack, 0x50, flags, 8192, 0, 0)
    pseudo = GUEST_IP + GATEWAY + struct.pack("!BBH", 0, 6, len(header) + len(payload))
    return header[:16] + struct.pack("!H", checksum(pseudo + header + payload)) + header[18:] + payload


def ip_payload(frame, protocol):
    if len(frame) < 34 or frame[12:14] != b"\x08\x00" or frame[23] != protocol:
        return None
    size = int.from_bytes(frame[16:18], "big")
    return frame[14 + (frame[14] & 15) * 4 : 14 + size]


class Nat:
    def __init__(self, host_loopback):
        self.ptr = api.nat_ipv4_new(host_loopback)
        assert self.ptr
        self.buffer = C.create_string_buffer(1518)

    def close(self):
        api.nat_free(self.ptr)
        self.ptr = None

    def send(self, frame):
        assert api.nat_send(self.ptr, frame, len(frame))

    def poll(self):
        assert api.nat_poll(self.ptr) >= 0

    def save_state(self):
        state = bytearray()

        @state_io
        def append(source, length, _):
            if len(state) + length > 65536:
                return -1
            state.extend(C.string_at(source, length))
            return length

        assert api.nat_state_save(self.ptr, append, None) == 0
        assert state
        return api.nat_state_version(), bytes(state)

    def restore_state(self, version, state):
        offset = 0

        @state_io
        def read(destination, length, _):
            nonlocal offset
            if offset + length > len(state):
                return -1
            C.memmove(destination, state[offset:offset + length], length)
            offset += length
            return length

        assert api.nat_state_load(self.ptr, version, read, None) == 0
        assert offset == len(state)

    def wait(self, predicate):
        end = time.monotonic() + 2.0
        while time.monotonic() < end:
            self.poll()
            while (count := api.nat_receive(self.ptr, self.buffer, len(self.buffer))) != 0:
                assert count > 0
                packet = self.buffer.raw[:count]
                if predicate(packet):
                    return packet
            time.sleep(0.001)
        raise AssertionError("Timed out waiting for a matching Ethernet frame")

    def arp_gateway(self):
        self.send(ethernet(BROADCAST, 0x0806,
                           bytes.fromhex("0001 0800 0604 0001") +
                           GUEST_MAC + GUEST_IP + bytes(6) + GATEWAY))
        arp = self.wait(lambda frame: frame[12:14] == b"\x08\x06")
        assert arp[20:22] == b"\x00\x02" and arp[28:32] == GATEWAY
        assert arp[32:38] == GUEST_MAC and arp[38:42] == GUEST_IP
        return arp[22:28]


def dhcp_offer(nat, guest_mac):
    xid = b"\xa1\xa2\xa3\xa4"
    bootp = struct.pack("!BBBB4sHH", 1, 1, 6, 0, xid, 0, 0x8000)
    bootp = (bootp + bytes(16) + guest_mac).ljust(236, b"\0")
    discover = bootp + bytes.fromhex("63825363 350101 ff")
    nat.send(ipv4(BROADCAST, 17, udp(68, 67, discover), ANY_IP, ALL_IP, guest_mac))
    response = nat.wait(lambda frame: (body := ip_payload(frame, 17)) is not None
                        and body[:4] == struct.pack("!HH", 67, 68))
    reply = ip_payload(response, 17)[8:]
    assert reply[0] == 2 and reply[4:8] == xid
    return reply[16:20]


def check_dhcp_restores(state):
    second_client = bytes.fromhex("02504f434b02")
    fresh = Nat(host_loopback=True)
    try:
        assert dhcp_offer(fresh, second_client) == GUEST_IP
    finally:
        fresh.close()

    restored = Nat(host_loopback=True)
    try:
        restored.restore_state(*state)
        assert dhcp_offer(restored, second_client) == socket.inet_aton("10.0.2.16")
        assert dhcp_offer(restored, GUEST_MAC) == GUEST_IP
    finally:
        restored.close()


def check_udp(nat, gateway_mac):
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
        receiver.bind(("127.0.0.1", 0))
        receiver.settimeout(1)
        server_port = receiver.getsockname()[1]
        nat.send(ipv4(gateway_mac, 17, udp(40001, server_port, b"guest datagram")))
        payload, peer = receiver.recvfrom(1024)
        assert payload == b"guest datagram"
        receiver.sendto(b"host datagram", peer)
        response = nat.wait(lambda frame: (body := ip_payload(frame, 17)) is not None
                            and body[:4] == struct.pack("!HH", server_port, 40001))
        assert response[26:34] == GATEWAY + GUEST_IP
        assert ip_payload(response, 17)[8:] == b"host datagram"


def check_tcp(nat, gateway_mac):
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(1)
        server_port = listener.getsockname()[1]
        guest_port = 40002

        def send(seq, ack, flags, payload=b""):
            nat.send(ipv4(gateway_mac, 6, tcp(guest_port, server_port, seq, ack, flags, payload)))

        def flow(frame):
            body = ip_payload(frame, 6)
            return body if body and body[:4] == struct.pack("!HH", server_port, guest_port) else None

        send(1000, 0, 0x02)
        syn = flow(nat.wait(lambda frame: (body := flow(frame)) is not None and body[13] & 0x12 == 0x12))
        target_seq, target_ack = struct.unpack_from("!II", syn, 4)
        assert target_ack == 1001
        send(1001, target_seq + 1, 0x10)
        peer, _ = listener.accept()
        with peer:
            peer.settimeout(1)
            send(1001, target_seq + 1, 0x18, b"guest stream")
            nat.poll()
            assert peer.recv(1024) == b"guest stream"
            peer.sendall(b"host stream")
            response = flow(nat.wait(lambda frame: (body := flow(frame)) is not None
                                    and body[(body[12] >> 4) * 4 :] == b"host stream"))
            assert struct.unpack_from("!I", response, 8)[0] == 1013
            restored = Nat(host_loopback=True)
            try:
                restored.restore_state(*nat.save_state())
                resumed_gateway = restored.arp_gateway()
                next_ack = (struct.unpack_from("!I", response, 4)[0] + len(b"host stream")) & 0xFFFFFFFF
                restored.send(ipv4(resumed_gateway, 6, tcp(guest_port, server_port,
                                                          1013, next_ack, 0x18, b"after restore")))
                restored.wait(lambda frame: (body := flow(frame)) is not None and body[13] & 0x04)
            finally:
                restored.close()


def check_loopback_disabled(state=None):
    nat = Nat(host_loopback=False)
    try:
        if state is not None:
            nat.restore_state(*state)
        mac = nat.arp_gateway()
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
            receiver.bind(("127.0.0.1", 0))
            receiver.setblocking(False)
            nat.send(ipv4(mac, 17, udp(40003, receiver.getsockname()[1], b"must be filtered")))
            nat.poll()
            try:
                receiver.recvfrom(1024)
            except BlockingIOError:
                return
            raise AssertionError("disabled loopback accepted a datagram")
    finally:
        nat.close()


if __name__ == "__main__":
    backend = Nat(host_loopback=True)
    try:
        mac = backend.arp_gateway()
        assert dhcp_offer(backend, GUEST_MAC) == GUEST_IP
        check_udp(backend, mac)
        check_tcp(backend, mac)
        dhcp_state = backend.save_state()
    finally:
        backend.close()
    check_loopback_disabled()
    check_loopback_disabled(dhcp_state)
    check_dhcp_restores(dhcp_state)
    print("ARP, DHCP, bidirectional UDP/TCP, disabled loopback, restored leases and TCP reset passed")
