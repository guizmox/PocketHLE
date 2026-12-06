# WinCE network test bench

## Capabilities

| Path | Scope |
| --- | --- |
| WinINet | Application HTTP and HTTPS through Windows WinHTTP or the Android Java provider. See [browser setup and compatibility](../../docs/WINDOWS-CE.md#desktop-applications-and-connectivity). |
| Default Winsock HLE | Local host information. IPv4 sockets fail with `WSAEAFNOSUPPORT`. |
| CE4 native AFD | Linux Release test with the original provider installer and `ws2.dll`. Provider registration, IPv4 UDP socket creation, close and cleanup pass with the virtual adapter disabled. |
| CE6 NE2000/NAT | Linux Release test with the original NDIS, NE2000, TCP/IP, AFD and Winsock. The guest sends UDP to a host loopback echo and validates the reply. |

The opt-in test paths do not configure a public network connection.
CE4 Ethernet needs a compatible miniport. The tested CE4 image lacks its
registered NE2000, LAN91C111 and VMINI DLLs. The tested CE6 miniport requires
`NdisQueryPacket`, absent from that CE4 image's NDIS.
Automatic network configuration and Windows/Android NAT remain unvalidated.
Snapshot capture rejects native network probes while enabled, as well as an
active host frame transport or outstanding driver buffers and aliases.

## Build and fixtures

Run from the repository root. Supply private writable copies of the original
ARM images and their registry exports. The test scripts generate probe
executables inside these copies and keep output in separate device directories.

```sh
cargo build --release --locked --no-default-features -p pocket-cli --features unicorn
```

For the CE6 bench, prepare these paths relative to `repro/ce-network`:

- `probe-ce6/Windows/` with the original stack and NE2000 miniport.
- `isa-ce6/registry.json` with the ISA adapter instance `NE20001`. The bench
  copies it and sets the adapter's `NetworkAddress`.
- Writable `ne2000-ce6/` and `../../build-tools/tmp/` directories for runner output.

Build the Linux slirp bridge and run its host tests.

```sh
mkdir -p repro/ce-network/ne2000-ce6 build-tools/tmp
cc -O2 -Wall -Wextra -Werror -fPIC -shared \
  repro/ce-network/nat/slirp_backend.c \
  -o repro/ce-network/nat/libpocket-nat-probe.so $(pkg-config --cflags --libs slirp)
python3 repro/ce-network/nat/test_slirp_backend.py
```

## Run the native probes

CE4 initializes AFD and opens and closes an IPv4 UDP socket. The runner
enables `POCKETHLE_NATIVE_CE_API` and disables the virtual NIC and frame link.

```sh
CE4_TEST_ROOT=/path/to/private-ce4 \
CE4_TEST_REGISTRY=/path/to/ce4/registry.json \
CE4_TEST_OUT=/path/to/ce4-probe-output \
EXPECT_SUCCESS=1 bash repro/ce-network/run-ce4-afd-probe.sh target/release/pockethle
```

CE6 uses static IPv4 and explicitly binds TCP/IP to NE20001. The runner
enables `POCKETHLE_NE2000_PROBE` and points the frame link at the isolated
host test. The delayed echo checks allocation and release of the native
receive buffer alias as well as payload delivery and socket closure.

```sh
python3 repro/ce-network/nat/run_echo_frame.py target/release/pockethle \
  --winsock --static --bind-ipv4 --max-slices 180000 \
  --reply-delay-ms 25 --require-alias --mac 026162636465
```

Omit the Winsock-specific options to test the lower-level NDISUIO path.
See [WinCE image setup](../../docs/WINDOWS-CE.md) for ordinary launches.
