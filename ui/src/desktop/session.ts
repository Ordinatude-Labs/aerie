/**
 * The browser side of the desktop stream.
 *
 * The socket carries raw RFB bytes. This module runs the handshake, decodes
 * each `FramebufferUpdate` with the pure decoder in `rfb.ts`, and sends
 * keyboard and pointer events back as binary frames.
 *
 * The ticket is a bearer credential. It goes into the WebSocket subprotocol
 * and nowhere else: not the URL, not a log, not a stored field.
 */

import {
  framebufferUpdateLength,
  framebufferUpdateRequest,
  keyEvent,
  parseFramebufferUpdate,
  parseSecurityResult,
  parseSecurityTypes,
  parseServerInit,
  parseVersion,
  pointerEvent,
  setPixelFormatRequest,
  toRgba,
} from "./rfb"

/** The subprotocol prefix for a desktop connection. */
const SUBPROTOCOL_PREFIX = "aerie.desktop."

/**
 * The bare subprotocol that the hub selects.
 *
 * A browser refuses an upgrade when the server selects a name that the page did
 * not offer, and the hub never echoes the ticket. So the page offers the bare
 * name as well as the ticket name, and the hub selects the bare name.
 */
const SUBPROTOCOL = "aerie.desktop"

/** The close code for a protocol or socket error, from the application range. */
const CLOSE_PROTOCOL_ERROR = 4002

/** The client version that this decoder speaks. */
const CLIENT_VERSION = "RFB 003.008\n"

/** The `None` security type. */
const SECURITY_TYPE_NONE = 1

/** The RFB `FramebufferUpdate` server message type. */
const MESSAGE_FRAMEBUFFER_UPDATE = 0

/** The shared flag that asks the server for a shared session. */
const CLIENT_SHARED = 1

/** The version message length. */
const VERSION_LENGTH = 12

/** The `ServerInit` header before the name. */
const SERVER_INIT_HEADER = 24

/** Bytes per RGBA pixel. */
const BYTES_PER_PIXEL = 4

/** The RFB 3.7 version string, which compares correctly as text. */
const VERSION_3_7 = "RFB 003.007"

/** The RFB 3.8 version string, which compares correctly as text. */
const VERSION_3_8 = "RFB 003.008"

/** The handshake steps, in order. */
const STEP = {
  VERSION: "version",
  SECURITY: "security",
  SECURITY_RESULT: "security-result",
  SERVER_INIT: "server-init",
  READY: "ready",
} as const

type Step = (typeof STEP)[keyof typeof STEP]

/** The pointer button mask bits. */
export const POINTER_BUTTON = {
  LEFT: 1,
  MIDDLE: 2,
  RIGHT: 4,
} as const

/** Options for a desktop connection. */
export interface DesktopSessionOptions {
  /** The hub WebSocket URL, for example `wss://hub/desktop/sessions/42`. */
  url: string
  /** The single-use ticket. It is used only in the subprotocol. */
  ticket: string
  /** When true, input calls are dropped and nothing is sent. */
  viewOnly?: boolean
  /**
   * Called for each decoded update with the whole frame.
   *
   * The buffer is reused for the next update. Draw it or copy it before the
   * call returns.
   */
  onFrame: (rgba: Uint8ClampedArray, width: number, height: number) => void
  /** Called on a protocol or socket error, with a message that has no ticket. */
  onError?: (message: string) => void
  /** Called once when the server or socket ends the connection. */
  onClose?: (reason: string) => void
}

/** An open desktop connection. */
export interface DesktopSession {
  /** Send a key press or release. It does nothing in view-only mode. */
  sendKey: (down: boolean, keysym: number) => void
  /** Send a pointer event. It does nothing in view-only mode. */
  sendPointer: (mask: number, x: number, y: number) => void
  /**
   * Paste text into the desktop.
   *
   * The frame is JSON on the same socket, because a binary frame is always
   * input for the machine. The agent turns the text into an RFB cut-text
   * message and refuses it on a view-only session, so this does nothing there.
   */
  sendPaste: (text: string) => void
  /** Close the socket. It is safe to call more than once. */
  close: () => void
}

/** Join two byte arrays. */
function concat(left: Uint8Array, right: Uint8Array): Uint8Array {
  const joined = new Uint8Array(left.length + right.length)
  joined.set(left, 0)
  joined.set(right, left.length)
  return joined
}

/**
 * Open a desktop session.
 *
 * The socket connects with the ticket subprotocol and requests the 32-bit
 * pixel format before the first update, so the decoder reads bytes as RGBA.
 */
export function openDesktopSession(
  options: DesktopSessionOptions,
): DesktopSession {
  const viewOnly = options.viewOnly === true
  let step: Step = STEP.VERSION
  let expectSecurityResult = false
  let pending: Uint8Array<ArrayBufferLike> = new Uint8Array(0)
  let width = 0
  let height = 0
  let frame = new Uint8ClampedArray(0)
  let ended = false

  const socket = new WebSocket(options.url, [
    SUBPROTOCOL,
    `${SUBPROTOCOL_PREFIX}${options.ticket}`,
  ])
  socket.binaryType = "arraybuffer"

  /** End the session once, with a message that has no ticket. */
  function fail(message: string): void {
    if (ended) {
      return
    }
    ended = true
    pending = new Uint8Array(0)
    options.onError?.(message)
    socket.close(CLOSE_PROTOCOL_ERROR, "protocol error")
  }

  /** End the session after a clean close. */
  function finish(reason: string): void {
    if (ended) {
      return
    }
    ended = true
    pending = new Uint8Array(0)
    options.onClose?.(reason)
  }

  /** Send bytes only while the socket is open. */
  function send(bytes: Uint8Array<ArrayBufferLike>): void {
    if (socket.readyState === WebSocket.OPEN) {
      const copy = new Uint8Array(bytes.byteLength)
      copy.set(bytes)
      socket.send(copy.buffer)
    }
  }

  /** Run the handshake until it needs more bytes, then decode frames. */
  function advance(): void {
    let progressed = true
    while (progressed && !ended) {
      progressed = runStep()
    }
  }

  /** Run one step. Return true when the step consumed bytes. */
  function runStep(): boolean {
    switch (step) {
      case STEP.VERSION:
        return runVersionStep()
      case STEP.SECURITY:
        return runSecurityStep()
      case STEP.SECURITY_RESULT:
        return runSecurityResultStep()
      case STEP.SERVER_INIT:
        return runServerInitStep()
      default:
        return readFrame()
    }
  }

  /** Read the server's version and reply with ours. */
  function runVersionStep(): boolean {
    if (pending.length < VERSION_LENGTH) {
      return false
    }
    const version = parseVersion(pending.subarray(0, VERSION_LENGTH))
    if (version < VERSION_3_7) {
      throw new Error(`unsupported RFB version ${version}`)
    }
    expectSecurityResult = version >= VERSION_3_8
    pending = pending.subarray(VERSION_LENGTH)
    send(new TextEncoder().encode(CLIENT_VERSION))
    step = STEP.SECURITY
    return true
  }

  /** Read the security types and choose None. */
  function runSecurityStep(): boolean {
    if (pending.length < 1) {
      return false
    }
    const count = pending[0] ?? 0
    if (pending.length < 1 + count) {
      return false
    }
    const list = pending.subarray(0, 1 + count)
    parseSecurityTypes(list)
    pending = pending.subarray(list.length)
    send(new Uint8Array([SECURITY_TYPE_NONE]))
    if (expectSecurityResult) {
      step = STEP.SECURITY_RESULT
    } else {
      send(new Uint8Array([CLIENT_SHARED]))
      step = STEP.SERVER_INIT
    }
    return true
  }

  /** Read the security result and share the session. */
  function runSecurityResultStep(): boolean {
    if (pending.length < 4) {
      return false
    }
    parseSecurityResult(pending.subarray(0, 4))
    pending = pending.subarray(4)
    send(new Uint8Array([CLIENT_SHARED]))
    step = STEP.SERVER_INIT
    return true
  }

  /** Read ServerInit, size the frame, and ask for the pixel format and a frame. */
  function runServerInitStep(): boolean {
    if (pending.length < SERVER_INIT_HEADER) {
      return false
    }
    const view = new DataView(
      pending.buffer,
      pending.byteOffset,
      pending.byteLength,
    )
    const nameLength = view.getUint32(20, false)
    if (pending.length < SERVER_INIT_HEADER + nameLength) {
      return false
    }
    const init = parseServerInit(
      pending.subarray(0, SERVER_INIT_HEADER + nameLength),
    )
    pending = pending.subarray(SERVER_INIT_HEADER + nameLength)
    width = init.width
    height = init.height
    frame = new Uint8ClampedArray(width * height * BYTES_PER_PIXEL)
    send(setPixelFormatRequest())
    send(framebufferUpdateRequest(false, 0, 0, width, height))
    step = STEP.READY
    return true
  }

  /** Decode one whole frame from the pending bytes, or wait for more. */
  function readFrame(): boolean {
    if (pending.length < 4) {
      return false
    }
    if (pending[0] !== MESSAGE_FRAMEBUFFER_UPDATE) {
      throw new Error(
        `unsupported server message type ${pending[0]}; only FramebufferUpdate (0) is supported`,
      )
    }
    const total = framebufferUpdateLength(pending)
    if (total === null || pending.length < total) {
      return false
    }
    const message = pending.subarray(0, total)
    pending = pending.subarray(total)
    for (const rect of parseFramebufferUpdate(message)) {
      blit(rect.x, rect.y, rect.width, rect.height, rect.pixels)
    }
    options.onFrame(frame, width, height)
    send(framebufferUpdateRequest(true, 0, 0, width, height))
    return true
  }

  /** Copy one Raw rectangle into the whole-frame buffer. */
  function blit(
    x: number,
    y: number,
    rectWidth: number,
    rectHeight: number,
    raw: Uint8Array,
  ): void {
    if (x + rectWidth > width || y + rectHeight > height) {
      throw new Error(
        `framebuffer rectangle at ${x},${y} size ${rectWidth}x${rectHeight} is outside ${width}x${height}`,
      )
    }
    const rgba = toRgba(raw, rectWidth, rectHeight)
    for (let row = 0; row < rectHeight; row += 1) {
      const from = row * rectWidth * BYTES_PER_PIXEL
      const to = ((y + row) * width + x) * BYTES_PER_PIXEL
      frame.set(rgba.subarray(from, from + rectWidth * BYTES_PER_PIXEL), to)
    }
  }

  socket.addEventListener("message", (event: MessageEvent) => {
    if (ended) {
      return
    }
    if (!(event.data instanceof ArrayBuffer)) {
      fail("the desktop socket sent a text frame, expected binary")
      return
    }
    pending = concat(pending, new Uint8Array(event.data))
    try {
      advance()
    } catch (error: unknown) {
      fail(error instanceof Error ? error.message : "unknown RFB error")
    }
  })

  socket.addEventListener("error", () => {
    fail("the desktop socket failed")
  })

  socket.addEventListener("close", (event: CloseEvent) => {
    finish(event.reason === "" ? "the desktop session closed" : event.reason)
  })

  return {
    sendKey(down: boolean, keysym: number): void {
      if (viewOnly || ended) {
        return
      }
      send(keyEvent(down, keysym))
    },
    sendPointer(mask: number, x: number, y: number): void {
      if (viewOnly || ended) {
        return
      }
      send(pointerEvent(mask, x, y))
    },
    sendPaste(text: string): void {
      if (viewOnly || ended) {
        return
      }
      if (socket.readyState === WebSocket.OPEN) {
        socket.send(JSON.stringify({ clipboard: { text } }))
      }
    },
    close(): void {
      if (ended) {
        return
      }
      ended = true
      pending = new Uint8Array(0)
      socket.close()
    },
  }
}
