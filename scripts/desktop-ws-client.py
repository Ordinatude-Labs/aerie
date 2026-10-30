#!/usr/bin/env python3
"""Connect to the hub's desktop WebSocket and prove the first RFB frame.

The ticket is read from standard input, so it never appears in the process
argument list, and it is never printed. The client offers it in
`Sec-WebSocket-Protocol` exactly as a browser would, sends the `Origin` header,
and asserts that the reply selects the bare `aerie.desktop` subprotocol. It then
reads server frames (RFC 6455, unmasked, opcode 2) until the first binary
payload arrives and asserts that it begins with the RFB version string.

Standard library only: base64, os, socket, struct, sys.
"""

import base64
import os
import socket
import struct
import sys

RFB_PREFIX = b"RFB 003."


def fail(message):
    sys.stderr.write("desktop-ws-client.py: %s\n" % message)
    raise SystemExit(1)


class Reader:
    """Reads from a socket with a buffer that may already hold bytes."""

    def __init__(self, sock, buffered=b""):
        self.sock = sock
        self.buffer = buffered

    def read(self, count):
        while len(self.buffer) < count:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise OSError("the peer closed after %d of %d bytes"
                              % (len(self.buffer), count))
            self.buffer += chunk
        out, self.buffer = self.buffer[:count], self.buffer[count:]
        return out

    def head(self):
        while b"\r\n\r\n" not in self.buffer:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise OSError("the peer closed inside the HTTP reply")
            self.buffer += chunk
            if len(self.buffer) > 65536:
                raise OSError("the HTTP reply head is over 64 KiB")
        end = self.buffer.index(b"\r\n\r\n")
        head = self.buffer[:end]
        self.buffer = self.buffer[end + 4:]
        return head.decode("latin-1")


def send_frame(sock, opcode, payload):
    """Send one masked client frame. A client frame must be masked."""
    length = len(payload)
    header = bytearray([0x80 | opcode])
    mask_bit = 0x80
    if length < 126:
        header.append(mask_bit | length)
    elif length < 65536:
        header.append(mask_bit | 126)
        header += struct.pack(">H", length)
    else:
        header.append(mask_bit | 127)
        header += struct.pack(">Q", length)
    mask = os.urandom(4)
    header += mask
    body = bytes(byte ^ mask[i % 4] for i, byte in enumerate(payload))
    sock.sendall(bytes(header) + body)


def read_frame(reader):
    """Read one server frame and return (fin, opcode, payload).

    A server frame is never masked; a masked one is a protocol error.
    """
    first, second = reader.read(2)
    fin = bool(first & 0x80)
    opcode = first & 0x0F
    if second & 0x80:
        raise OSError("the server sent a masked frame")
    length = second & 0x7F
    if length == 126:
        length = struct.unpack(">H", reader.read(2))[0]
    elif length == 127:
        length = struct.unpack(">Q", reader.read(8))[0]
        if length & (1 << 63):
            raise OSError("the server frame length has the high bit set")
    return fin, opcode, reader.read(length)


def handshake(sock, host, port, session, origin, ticket):
    key = base64.b64encode(os.urandom(16)).decode("ascii")
    request = (
        "GET /admin/desktop/%s HTTP/1.1\r\n"
        "Host: %s:%d\r\n"
        "Upgrade: websocket\r\n"
        "Connection: Upgrade\r\n"
        "Sec-WebSocket-Key: %s\r\n"
        "Sec-WebSocket-Version: 13\r\n"
        "Origin: %s\r\n"
        "Sec-WebSocket-Protocol: aerie.desktop.%s\r\n"
        "\r\n" % (session, host, port, key, origin, ticket)
    )
    sock.sendall(request.encode("ascii"))
    reader = Reader(sock)
    lines = reader.head().split("\r\n")
    status = lines[0].split()
    if len(status) < 2 or status[1] != "101":
        fail("the upgrade was refused: %s" % lines[0])
    selected = None
    for line in lines[1:]:
        name, _, value = line.partition(":")
        if name.strip().lower() == "sec-websocket-protocol":
            selected = value.strip()
    if selected != "aerie.desktop":
        fail("the reply selected subprotocol %r, not 'aerie.desktop'" % (selected,))
    return reader


def first_binary_frame(reader, sock):
    """Read until the first binary payload that starts with RFB."""
    fragments = b""
    while True:
        fin, opcode, payload = read_frame(reader)
        if opcode == 0x2:
            fragments = payload
            if fragments.startswith(RFB_PREFIX):
                return fragments
            if fin:
                fail("the first binary frame began %r, not RFB" % (fragments[:16],))
        elif opcode == 0x0:
            fragments += payload
            if fragments.startswith(RFB_PREFIX):
                return fragments
        elif opcode == 0x8:
            fail("the server closed before the first binary frame")
        elif opcode == 0x9:
            send_frame(sock, 0xA, payload)
        elif opcode in (0x1, 0xA):
            continue
        else:
            fail("the server sent an unknown opcode %d" % opcode)


def main():
    if len(sys.argv) != 6:
        fail("usage: desktop-ws-client.py HOST PORT SESSION ORIGIN TIMEOUT")
    host, port, session, origin, timeout = sys.argv[1:]
    port = int(port)
    timeout = float(timeout)
    ticket = sys.stdin.read().strip()
    if not ticket:
        fail("no ticket arrived on standard input")

    sock = socket.create_connection((host, port), 10)
    sock.settimeout(timeout)
    reader = handshake(sock, host, port, session, origin, ticket)
    frame = first_binary_frame(reader, sock)
    version = frame[:12].decode("ascii", "replace").rstrip("\n")
    print("subprotocol aerie.desktop; first binary frame %d bytes: %s"
          % (len(frame), version))
    try:
        send_frame(sock, 0x8, struct.pack(">H", 1000))
    except OSError:
        pass
    sock.close()


if __name__ == "__main__":
    try:
        main()
    except OSError as error:
        fail("the socket failed: %s" % error)
