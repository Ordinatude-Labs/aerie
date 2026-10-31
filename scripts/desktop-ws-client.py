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


def binary_frame(reader, sock):
    """Read the next WebSocket binary payload, answering a ping if one arrives."""
    discontinuous = False
    fragments = b""
    while True:
        fin, opcode, payload = read_frame(reader)
        if opcode == 0x2:
            fragments = payload
            discontinuous = not fin
            return fragments, discontinuous
        if opcode == 0x0:
            fragments += payload
            discontinuous = not fin
            return fragments, discontinuous
        if opcode == 0x8:
            fail("the server closed the stream")
        if opcode == 0x9:
            send_frame(sock, 0xA, payload)
        elif opcode in (0x1, 0xA):
            continue
        else:
            fail("the server sent an unknown opcode %d" % opcode)


def rfb_message_len(data):
    """Return the length of the RFB server message at the front, or None."""
    kind = data[0]
    if kind == 0:
        # FramebufferUpdate: type, padding, then a count of two bytes, then one
        # twelve-byte rectangle header for each. Raw encoding carries the pixels,
        # so the whole length is known once the headers are.
        if len(data) < 4:
            return None
        count = int.from_bytes(data[2:4], "big")
        length = 4
        for index in range(count):
            start = 4 + index * 12
            if len(data) < start + 12:
                return None
            width = int.from_bytes(data[start + 4:start + 6], "big")
            height = int.from_bytes(data[start + 6:start + 8], "big")
            length += 12 + width * height * 4
        return length
    if kind == 1:
        # SetColourMapEntries.
        if len(data) < 6:
            return None
        return 6 + int.from_bytes(data[4:6], "big") * 6
    if kind == 2:
        # Bell.
        return 1
    if kind == 3:
        # ServerCutText.
        if len(data) < 8:
            return None
        return 8 + int.from_bytes(data[4:8], "big")
    fail("the server sent RFB message type %d, which this client does not know" % kind)


class Stream:
    """The server's RFB byte stream, carried by many WebSocket frames.

    The hub relays the VNC bytes as they arrive, so an RFB message can be one
    WebSocket frame, part of one, or several. Reading through this class is what
    makes an assertion about a framebuffer update a statement about the desktop
    and not about the socket.
    """

    def __init__(self, reader, sock):
        self.reader = reader
        self.sock = sock
        self.data = b""

    def fill(self, count):
        """Read frames until at least `count` bytes are buffered."""
        while len(self.data) < count:
            piece, _ = binary_frame(self.reader, self.sock)
            self.data += piece
        return self.data

    def take(self, count):
        """Take `count` bytes off the stream."""
        self.fill(count)
        head, self.data = self.data[:count], self.data[count:]
        return head

    def message(self):
        """Take one whole RFB server message."""
        while True:
            if self.data:
                needed = rfb_message_len(self.data)
                if needed is not None:
                    return self.take(needed)
            piece, _ = binary_frame(self.reader, self.sock)
            self.data += piece

    def send(self, payload):
        """Send one client message in its own WebSocket frame."""
        send_frame(self.sock, 0x2, payload)


def main():
    if len(sys.argv) not in (6, 7):
        fail("usage: desktop-ws-client.py HOST PORT SESSION ORIGIN TIMEOUT [probe]")
    host, port, session, origin, timeout = sys.argv[1:6]
    probe = sys.argv[6] if len(sys.argv) == 7 else ""
    port = int(port)
    timeout = float(timeout)
    ticket = sys.stdin.read().strip()
    if not ticket:
        fail("no ticket arrived on standard input")

    sock = socket.create_connection((host, port), 10)
    sock.settimeout(timeout)
    reader = handshake(sock, host, port, session, origin, ticket)
    stream = Stream(reader, sock)

    greeting = stream.take(12).decode("ascii", "replace").rstrip("\n")
    if not greeting.startswith("RFB "):
        fail("the first bytes were %r, not an RFB version" % (greeting,))
    major = int(greeting[4:7])
    minor = int(greeting[8:11])

    # The client answers with the version it will speak, and only then does the
    # server send its security types. A client that skips this waits for ever,
    # which is how this check first failed.
    stream.send(b"RFB 003.008\n")

    offered = stream.take(1)[0]
    if offered == 0:
        reason = stream.take(int.from_bytes(stream.take(4), "big"))
        fail("the desktop refused the connection: %r" % (reason,))
    types = stream.take(offered)
    if 1 not in types:
        fail("the desktop offers no None security type: %r" % (types,))
    stream.send(b"\x01")
    if (major, minor) >= (3, 8):
        result = stream.take(4)
        if result != b"\x00\x00\x00\x00":
            fail("the desktop rejected the security choice")

    # ClientInit: one byte, the shared-desktop flag. The server answers with
    # ServerInit, which carries the screen size and the desktop name.
    stream.send(b"\x01")
    init = stream.take(24)
    width = int.from_bytes(init[0:2], "big")
    height = int.from_bytes(init[2:4], "big")
    name = stream.take(int.from_bytes(init[20:24], "big")).decode("utf-8", "replace")

    # The three messages a client must send before the server paints anything.
    # A view-only session used to refuse all of them, which is why the safe mode
    # showed nothing at all.
    stream.send(bytes([0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]))
    stream.send(bytes([2, 0, 0, 1]) + (0).to_bytes(4, "big"))
    if probe == "key":
        # A key press on a session that was opened without input. The agent must
        # drop this and keep the session: a refused message is not a closed one.
        stream.send(bytes([4, 1, 0, 0, 0, 0, 0, 65]))
    stream.send(
        bytes([3, 0]) + bytes(4) + width.to_bytes(2, "big") + height.to_bytes(2, "big")
    )

    update = stream.message()
    if update[0] != 0:
        fail("the first message after the request was type %d, not an update" % update[0])
    rectangles = int.from_bytes(update[2:4], "big")
    if rectangles < 1:
        fail("the desktop sent an update with no rectangle")
    first_width = int.from_bytes(update[8:10], "big")
    first_height = int.from_bytes(update[10:12], "big")

    print("subprotocol aerie.desktop; server version %s" % greeting)
    print("desktop %r is %dx%d; first framebuffer update %dx%d, %d bytes"
          % (name, width, height, first_width, first_height, len(update)))
    if probe == "key":
        print("a key event was sent on this session and the update still arrived")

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
