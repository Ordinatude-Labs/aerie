/**
 * A pure RFB (VNC) decoder for the desktop stream.
 *
 * This module has no DOM types and no network code. Every function takes or
 * returns bytes, so the socket layer stays small and the protocol stays
 * testable by hand.
 *
 * The server runs with no authentication on the container loopback. The
 * browser authenticates to the hub with a ticket, so this decoder expects the
 * `None` security type and refuses everything else.
 */

/** The security type number for `None`. */
const SECURITY_TYPE_NONE = 1

/** The encoding number for `Raw`. */
const ENCODING_RAW = 0

/** The requested pixels have 32 bits. */
const BYTES_PER_PIXEL = 4

/** The version string must have this shape. */
const VERSION_PATTERN = /^RFB 003\.\d{3}$/

/** The version message is always 12 bytes. */
const VERSION_LENGTH = 12

/** The `ServerInit` header before the name. */
const SERVER_INIT_HEADER = 24

/** A full version string, for example `RFB 003.008`. */
export type RfbVersion = string

/** The server's pixel format, as sent in `ServerInit`. */
export interface PixelFormat {
  bitsPerPixel: number
  depth: number
  bigEndian: boolean
  trueColour: boolean
  redMax: number
  greenMax: number
  blueMax: number
  redShift: number
  greenShift: number
  blueShift: number
}

/** The `ServerInit` message. */
export interface ServerInit {
  width: number
  height: number
  name: string
  pixelFormat: PixelFormat
}

/** One rectangle of a `FramebufferUpdate`, in Raw encoding. */
export interface FramebufferRect {
  x: number
  y: number
  width: number
  height: number
  pixels: Uint8Array
}

/** One rectangle header inside a `FramebufferUpdate`. */
interface RectHeader {
  x: number
  y: number
  width: number
  height: number
  encoding: number
  dataOffset: number
}

/** The result of a scan of a `FramebufferUpdate`. */
interface UpdateScan {
  headers: RectHeader[]
  total: number
}

/**
 * The `SetPixelFormat` message for 32-bit true colour.
 *
 * The format is little-endian with 8/8/8 shifts. The decoder therefore always
 * reads bytes as red, green, blue, and alpha, and never handles the server's
 * native format.
 */
const PIXEL_FORMAT_REQUEST: readonly number[] = [
  0, 0, 0, 0,
  32, 24, 0, 1,
  0, 255, 0, 255, 0, 255,
  0, 8, 16, 0, 0, 0,
]

/**
 * Parse the `ProtocolVersion` message.
 *
 * Refuse anything that is not `RFB 003.` followed by three digits and a
 * newline. The newline is part of the 12-byte message.
 */
export function parseVersion(bytes: Uint8Array): RfbVersion {
  if (bytes.length !== VERSION_LENGTH) {
    throw new Error(
      `invalid RFB version message: expected ${VERSION_LENGTH} bytes, got ${bytes.length}`,
    )
  }
  const text = new TextDecoder().decode(bytes)
  const version = text.slice(0, VERSION_LENGTH - 1)
  if (bytes[VERSION_LENGTH - 1] !== 0x0a || !VERSION_PATTERN.test(version)) {
    throw new Error(
      `invalid RFB version "${text.trim()}": expected "RFB 003.xxx"`,
    )
  }
  return version
}

/**
 * Parse the security type list.
 *
 * An empty list reports a failure in RFB, so it is an error here. A list
 * without type 1 (`None`) is also an error: this server runs with no
 * authentication by design, so any other offer is a mistake.
 */
export function parseSecurityTypes(bytes: Uint8Array): number[] {
  need(bytes, 0, 1, "security type list")
  const view = dataView(bytes)
  const count = view.getUint8(0)
  if (count === 0) {
    throw new Error(
      "the RFB server offered no security types, which reports a failure",
    )
  }
  need(bytes, 1, count, "security type list")
  const types: number[] = []
  for (let index = 0; index < count; index += 1) {
    types.push(view.getUint8(1 + index))
  }
  if (!types.includes(SECURITY_TYPE_NONE)) {
    throw new Error(
      `the RFB server does not offer security type 1 (None); it offers [${types.join(", ")}]`,
    )
  }
  return types
}

/**
 * Check the `SecurityResult` message.
 *
 * With the `None` security type the server still sends this message. Status 0
 * means success. Any other status is a refusal.
 */
export function parseSecurityResult(bytes: Uint8Array): void {
  need(bytes, 0, 4, "security result")
  const status = dataView(bytes).getUint32(0, false)
  if (status !== 0) {
    throw new Error(
      `the RFB server refused the security handshake with status ${status}`,
    )
  }
}

/** Parse the `ServerInit` message. */
export function parseServerInit(bytes: Uint8Array): ServerInit {
  need(bytes, 0, SERVER_INIT_HEADER, "server init")
  const view = dataView(bytes)
  const width = view.getUint16(0, false)
  const height = view.getUint16(2, false)
  const pixelFormat: PixelFormat = {
    bitsPerPixel: view.getUint8(4),
    depth: view.getUint8(5),
    bigEndian: view.getUint8(6) !== 0,
    trueColour: view.getUint8(7) !== 0,
    redMax: view.getUint16(8, false),
    greenMax: view.getUint16(10, false),
    blueMax: view.getUint16(12, false),
    redShift: view.getUint8(14),
    greenShift: view.getUint8(15),
    blueShift: view.getUint8(16),
  }
  const nameLength = view.getUint32(20, false)
  need(bytes, SERVER_INIT_HEADER, nameLength, "server name")
  const name = new TextDecoder().decode(
    bytes.subarray(SERVER_INIT_HEADER, SERVER_INIT_HEADER + nameLength),
  )
  return { width, height, name, pixelFormat }
}

/** Build the 20-byte `SetPixelFormat` message. */
export function setPixelFormatRequest(): Uint8Array {
  return new Uint8Array(PIXEL_FORMAT_REQUEST)
}

/** Build the 10-byte `FramebufferUpdateRequest` message. */
export function framebufferUpdateRequest(
  incremental: boolean,
  x: number,
  y: number,
  width: number,
  height: number,
): Uint8Array {
  const bytes = [3, incremental ? 1 : 0]
  appendUint16(bytes, x, "x")
  appendUint16(bytes, y, "y")
  appendUint16(bytes, width, "width")
  appendUint16(bytes, height, "height")
  return new Uint8Array(bytes)
}

/**
 * Return the byte length of a complete `FramebufferUpdate`, or null when the
 * buffer holds only part of the message.
 *
 * The socket layer uses this to wait for a whole frame. An unsupported
 * encoding is an error, not a partial frame.
 */
export function framebufferUpdateLength(bytes: Uint8Array): number | null {
  const scan = scanUpdate(bytes, false)
  return scan === null ? null : scan.total
}

/**
 * Parse a complete `FramebufferUpdate` message with Raw rectangles.
 *
 * Any other encoding throws an error that names the encoding number. A
 * half-decoded frame is a wrong picture, so this function refuses rather than
 * skips.
 */
export function parseFramebufferUpdate(bytes: Uint8Array): FramebufferRect[] {
  const scan = scanUpdate(bytes, true)
  if (scan === null) {
    throw new Error("incomplete framebuffer update")
  }
  if (bytes.length !== scan.total) {
    throw new Error(
      `framebuffer update length mismatch: expected ${scan.total} bytes, got ${bytes.length}`,
    )
  }
  return scan.headers.map((header) => ({
    x: header.x,
    y: header.y,
    width: header.width,
    height: header.height,
    pixels: bytes.slice(
      header.dataOffset,
      header.dataOffset + header.width * header.height * BYTES_PER_PIXEL,
    ),
  }))
}

/** Build the 8-byte `KeyEvent` message. */
export function keyEvent(down: boolean, keysym: number): Uint8Array {
  const bytes = [4, down ? 1 : 0, 0, 0]
  appendUint32(bytes, keysym, "keysym")
  return new Uint8Array(bytes)
}

/** Build the 6-byte `PointerEvent` message. */
export function pointerEvent(mask: number, x: number, y: number): Uint8Array {
  const bytes = [5, checkByte(mask, "mask")]
  appendUint16(bytes, x, "x")
  appendUint16(bytes, y, "y")
  return new Uint8Array(bytes)
}

/**
 * Convert little-endian 32-bit pixels to RGBA for `ImageData`.
 *
 * The requested format puts red in bits 0 to 7, green in bits 8 to 15, and
 * blue in bits 16 to 23. Alpha is set to opaque.
 */
export function toRgba(
  raw: Uint8Array,
  width: number,
  height: number,
): Uint8ClampedArray {
  const pixelCount = width * height
  if (raw.length < pixelCount * BYTES_PER_PIXEL) {
    throw new Error(
      `short pixel data: expected ${pixelCount * BYTES_PER_PIXEL} bytes, got ${raw.length}`,
    )
  }
  const view = dataView(raw)
  const rgba = new Uint8ClampedArray(pixelCount * BYTES_PER_PIXEL)
  for (let index = 0; index < pixelCount; index += 1) {
    const offset = index * BYTES_PER_PIXEL
    rgba[offset] = view.getUint8(offset)
    rgba[offset + 1] = view.getUint8(offset + 1)
    rgba[offset + 2] = view.getUint8(offset + 2)
    rgba[offset + 3] = 255
  }
  return rgba
}

/** Scan a `FramebufferUpdate` for its headers and total length. */
function scanUpdate(bytes: Uint8Array, complete: boolean): UpdateScan | null {
  if (bytes.length < 4) {
    return incomplete(complete, "framebuffer update header")
  }
  const view = dataView(bytes)
  const messageType = view.getUint8(0)
  if (messageType !== 0) {
    throw new Error(
      `unsupported server message type ${messageType}; only FramebufferUpdate (0) is supported`,
    )
  }
  const count = view.getUint16(2, false)
  const headers: RectHeader[] = []
  let offset = 4
  for (let index = 0; index < count; index += 1) {
    if (bytes.length < offset + 12) {
      return incomplete(complete, "framebuffer rectangle header")
    }
    const header: RectHeader = {
      x: view.getUint16(offset, false),
      y: view.getUint16(offset + 2, false),
      width: view.getUint16(offset + 4, false),
      height: view.getUint16(offset + 6, false),
      encoding: view.getInt32(offset + 8, false),
      dataOffset: offset + 12,
    }
    if (header.encoding !== ENCODING_RAW) {
      throw new Error(
        `unsupported framebuffer encoding ${header.encoding}; only Raw (0) is supported`,
      )
    }
    headers.push(header)
    offset += 12 + header.width * header.height * BYTES_PER_PIXEL
  }
  if (bytes.length < offset) {
    return incomplete(complete, "framebuffer pixel data")
  }
  return { headers, total: offset }
}

/** Return null for a partial message, or throw when the caller needs a whole one. */
function incomplete(complete: boolean, what: string): null {
  if (complete) {
    throw new Error(`incomplete ${what}`)
  }
  return null
}

/** Return a view over exactly the bytes that the caller passed. */
function dataView(bytes: Uint8Array): DataView {
  return new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
}

/** Throw when the buffer does not hold the requested range. */
function need(
  bytes: Uint8Array,
  offset: number,
  count: number,
  what: string,
): void {
  if (offset + count > bytes.length) {
    throw new Error(
      `short RFB ${what}: expected ${offset + count} bytes, got ${bytes.length}`,
    )
  }
}

/** Check that a value is one byte. */
function checkByte(value: number, name: string): number {
  if (!Number.isInteger(value) || value < 0 || value > 0xff) {
    throw new Error(`${name} is not a byte: ${value}`)
  }
  return value
}

/** Append a 16-bit big-endian value. */
function appendUint16(target: number[], value: number, name: string): void {
  if (!Number.isInteger(value) || value < 0 || value > 0xffff) {
    throw new Error(`${name} is not a 16-bit value: ${value}`)
  }
  target.push((value >> 8) & 0xff, value & 0xff)
}

/** Append a 32-bit big-endian value. */
function appendUint32(target: number[], value: number, name: string): void {
  if (!Number.isInteger(value) || value < 0 || value > 0xffffffff) {
    throw new Error(`${name} is not a 32-bit value: ${value}`)
  }
  target.push(
    (value >>> 24) & 0xff,
    (value >>> 16) & 0xff,
    (value >>> 8) & 0xff,
    value & 0xff,
  )
}
