"""Configure the private CE6 image for the IPv4 network probe."""
from pathlib import Path


def configure_ipv4(snapshot, *, static=False, minimal=False):
    def multi(*names):
        return {
            "Raw": {
                "kind": 7,
                "bytes": list(("\0".join(names) + "\0\0").encode("utf-16le")),
            }
        }

    if minimal:
        key = snapshot["keys"].setdefault(r"hklm\comm\afd", {})
        key.update(stacks=multi("tcpstk"), helpers=multi("Dhcp", "Ws2Instl"))
    interface = snapshot["keys"].setdefault(r"hklm\comm\ne20001\parms\tcpip", {})
    interface["enabledhcp"] = {"Dword": int(not static)}
    if static:
        interface.update(ipaddress=multi("10.0.2.15"), subnetmask=multi("255.255.255.0"),
                         defaultgateway=multi("10.0.2.2"))


if __name__ == "__main__":
    import json
    import sys

    path = Path(sys.argv[1])
    snapshot = json.loads(path.read_bytes())
    configure_ipv4(snapshot, static="--static" in sys.argv[2:], minimal="--minimal" in sys.argv[2:])
    path.write_text(json.dumps(snapshot))
