import fcntl, socket, struct

HCIGETCONNINFO = 0x800448D5
LE_LINK = 0x80
READ_RSSI = 0x1405

def link_rssi(address, hci=0):
    """RSSI in dBm of a live LE connection, or None if there is no connection."""
    with socket.socket(socket.AF_BLUETOOTH, socket.SOCK_RAW, socket.BTPROTO_HCI) as s:
        s.bind((hci,))
        s.settimeout(1)
        req = bytearray(24)
        req[0:6] = bytes.fromhex(address.replace(":", ""))[::-1]
        req[6] = LE_LINK
        try:
            fcntl.ioctl(s.fileno(), HCIGETCONNINFO, req, True)
        except FileNotFoundError:
            return None
        handle = struct.unpack_from("<H", req, 8)[0]
        # only pass through the "command complete" event for Read RSSI
        s.setsockopt(0, 2, struct.pack("<IIIH2x", 1 << 4, 1 << 0x0E, 0, READ_RSSI))
        s.send(struct.pack("<BHBH", 1, READ_RSSI, 2, handle))
        ev = s.recv(64)
        return struct.unpack_from("<b", ev, 9)[0] if ev[6] == 0 else None
