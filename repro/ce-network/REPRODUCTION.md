# Réseau WinCE expérimental

Base Git `b5cd565` (main). Cumulatif avec Add/Replace Data. Utiliser une
branche de test séparée. Le réseau est activé pour le banc par
`POCKETHLE_NE2000_PROBE=1` et les snapshots réseau ne sont pas validés.

Vérifié en Release sur Linux avec la pile et le Winsock natifs de CE6.
Le banc configure IPv4 statiquement et rattache le protocole TCPIP de
l’image à NE20001. Les DLL, images WinCE, ruches et exécutables de test
sont des entrées locales du banc et ne sont pas inclus dans le ZIP.

Compiler le CLI avec `cargo build --release --locked --no-default-features
-p pocket-cli --features unicorn`. Utiliser le chemin de l’exécutable obtenu
dans la commande UDP ci-dessous à la place du nom de binaire du banc.
Compiler le pont du banc avec `cc -O2 -Wall -Wextra -Werror -fPIC -shared
repro/ce-network/nat/slirp_backend.c -o
repro/ce-network/nat/libpocket-nat-probe.so $(pkg-config --cflags --libs slirp)`.

# WinCE networking reproduction

The emulator with the private device and frame bridge is
`ne2000-ce6/pockethle-udp-frame-probe`. The prototype source is in the
separate `integration` checkout. It is not the normal Release build.

- Run `python3 repro/ce-network/nat/test_slirp_backend.py` from the workspace
  root. This checks ARP, DHCP, UDP, TCP and host loopback policy on Linux.
  It also checks that a new NAT instance restores the DHCP lease allocation
  and sends a TCP reset for an old connection. Live host sockets are not in
  the private NAT state.
- Run `python3 repro/ce-network/nat/run_echo_frame.py repro/ce-network/ne2000-ce6/pockethle-udp-frame-probe`.
  This uses the original CE6 NDIS and NDISUIO driver, writes an Ethernet frame
  from ARM, crosses the virtual card and NAT, receives a host echo, and
  checks the returned payload in the ARM application's read buffer.
  Run it again with `--mac 026162636465` to validate a second unicast address.
- Run `bash repro/ce-network/run-winsock-probe.sh` to reproduce the current
  application-layer failure without modifying the original extracted image.

The private registry passes an explicit per-adapter `NetworkAddress` to NDIS.
The low-level model presents a doubled NE2000 PROM. In this image the stock
driver reads that PROM in byte mode and defaults to its first six bytes. The
explicit NDIS setting makes the driver's receive address match the test
interface without relaxing the hardware unicast filter.

The HLE Winsock implementation rejects IPv4 socket creation with 10047.
With the untouched native CE6 Winsock DLL loaded by the probe under a
different name, `WSAStartup` succeeds but `socket(AF_INET, SOCK_DGRAM, 17)`
branches to `0xf100b390`. The CE6 implicit-call encoding
`(0xf1020000 - address) / 4` yields API set `0x53`, method `0x1c`.
The AFD start trace shows successful creation of a 38-method provider and
publication at `0x53`. It exits when `RegisterDirectMethods` fails.
The native kernel COREDLL passes the API-set handle and direct table to
kernel API-handle method 5. Its user-mode counterpart returns FALSE.
AFD subsequently needs `SetAPIErrorHandler` (kernel API-handle method 8)
and a handle-class registration (`0x8000000b`). Capture errors and guest
pointer/signature handling when implementing the kernel-provider path.
In the updated private binary, run
`bash repro/ce-network/run-winsock-probe.sh repro/ce-network/ne2000-ce6/pockethle-direct-api-probe ok`.
The direct table is registered successfully and AFD now calls
`SetAPIErrorHandler`. The user-mode call still reaches the unmapped
`0xf100b390` address until the kernel dispatch path is wired. The raw UDP
echo also passes on this updated binary. Tests exercise table ownership,
closing provider handles, and capture/restore in the handle domain.

The later `ne2000-ce6/pockethle-afd-handles-probe` binary supports the native
CE6 implicit-call table, AFD error handler registration, socket-class handles,
and `coredll!AFDSocket`. The real application opens and closes an IPv4 socket
with the supplied image's full AFD startup configuration.
Run `bash repro/ce-network/run-afd-dispatch-probe.sh
repro/ce-network/ne2000-ce6/pockethle-afd-handles-probe wsa_error`. The watch
captures a successful AFD startup in R8 and the Winsock socket in R10.

For the application-level UDP test, run
`python3 repro/ce-network/nat/run_echo_frame.py
repro/ce-network/ne2000-ce6/pockethle-afd-complete-probe
--winsock --static --bind-ipv4 --max-slices 180000
--reply-delay-ms 25 --require-alias --mac 026162636465`.
The probe configures `10.0.2.15` and explicitly binds the original TCPIP
protocol to NE20001 after the native AFD initialization. The pre-alias build
sends the actual UDP payload through the NIC and receives the echo on the NIC.
Its Winsock receive failed with WSAEFAULT when AFD requested a forced
asynchronous alias for the output buffer (descriptor `0x80000008`). The
complete build returns all 18 bytes through the original Winsock, checks
`closesocket` succeeded, and verifies successful allocation and release of
the alias. The original CE6 AFD helper list is used in this test.

The supplied CE4 image has registration entries for NE2000, LAN91C111 and
VMINI without their DLLs. The available CE6 driver imports
`NdisQueryPacket`, absent from the CE4 NDIS exports. Both COREDLL security
cookie ordinals used by the CE6 miniport are also absent from the CE4 native
exports. The original CE4 probe used the stock `AfdInitialize` entry. It published
API set `0x13`, then failed to register handle class `0x8000000b`.
Winsock returned INVALID_SOCKET. The baseline trace is in
`ne2000-ce6/winsock-probe-ce4`.

## CE4 AFD and socket lifetime

The CE4 test opts into native CE API dispatch with `POCKETHLE_NATIVE_CE_API=1`.
It runs the original AFD and loads the original `ws2.dll` by its standard
name. The original catalogue installer and application use that same DLL.
The test verifies AFD handle-class registration, a real AFD object handle,
`WSAStartup`, IPv4 UDP `socket`, `closesocket`, and `WSACleanup`. The virtual
NIC and frame bridge are disabled for this test.

Use a writable private copy of the complete extracted CE4 image and a registry
export matching that image. The test writes a PE into the private Windows
directory and copies the input registry into its output directory.

```sh
CE4_TEST_ROOT=/path/to/private-ce4 \
CE4_TEST_REGISTRY=/path/to/ce4/registry.json \
CE4_TEST_OUT=/path/to/ce4-probe-output \
EXPECT_SUCCESS=1 bash repro/ce-network/run-ce4-afd-probe.sh /path/to/pockethle
```

The handle registry uses the existing snapshot format. Live emulator network
snapshots, automatic interface configuration, Windows/Android NAT and public
Internet access still need end-to-end validation. CE4 Ethernet packet exchange
also requires an image with a compatible miniport.
