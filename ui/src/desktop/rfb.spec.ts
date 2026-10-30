import { describe, expect, it } from "vitest"
import {
  framebufferUpdateLength,
  framebufferUpdateRequest,
  keyEvent,
  parseFramebufferUpdate,
  parseSecurityTypes,
  parseServerInit,
  parseVersion,
  pointerEvent,
  setPixelFormatRequest,
  toRgba,
} from "./rfb"

/** Build a byte array from values. */
function bytes(...values: number[]): Uint8Array {
  return new Uint8Array(values)
}

/** Build the text bytes of a version string. */
function versionText(text: string): Uint8Array {
  return new TextEncoder().encode(text)
}

/** Build a little-endian 32-bit pixel. */
function pixel(red: number, green: number, blue: number): number[] {
  return [red, green, blue, 0]
}

/** Build one `ServerInit` message with a known layout. */
function serverInit(): Uint8Array {
  const name = new TextEncoder().encode("aerie")
  return bytes(
    0x02, 0x80,
    0x01, 0xe0,
    32, 24, 0, 1,
    0, 255, 0, 255, 0, 255,
    0, 8, 16, 0, 0, 0,
    0, 0, 0, name.length,
    ...name,
  )
}

describe("RFB version", () => {
  it("parses a good version", () => {
    expect(parseVersion(versionText("RFB 003.008\n"))).toBe("RFB 003.008")
  })

  it("refuses a version that is not RFB 003", () => {
    expect(() => parseVersion(versionText("RFB 004.001\n"))).toThrow(
      /RFB 003/,
    )
  })

  it("refuses a version without the newline", () => {
    expect(() => parseVersion(versionText("RFB 003.008X"))).toThrow()
  })
})

describe("security types", () => {
  it("returns the offered list when None is present", () => {
    expect(parseSecurityTypes(bytes(2, 1, 2))).toEqual([1, 2])
  })

  it("refuses an empty list", () => {
    expect(() => parseSecurityTypes(bytes(0))).toThrow(/no security types/)
  })

  it("refuses a list without type 1", () => {
    expect(() => parseSecurityTypes(bytes(2, 2, 16))).toThrow(/type 1/)
  })
})

describe("server init", () => {
  it("round trips a known message", () => {
    const init = parseServerInit(serverInit())
    expect(init.width).toBe(640)
    expect(init.height).toBe(480)
    expect(init.name).toBe("aerie")
    expect(init.pixelFormat.bitsPerPixel).toBe(32)
    expect(init.pixelFormat.depth).toBe(24)
    expect(init.pixelFormat.bigEndian).toBe(false)
    expect(init.pixelFormat.trueColour).toBe(true)
    expect(init.pixelFormat.redMax).toBe(255)
    expect(init.pixelFormat.greenMax).toBe(255)
    expect(init.pixelFormat.blueMax).toBe(255)
    expect(init.pixelFormat.redShift).toBe(0)
    expect(init.pixelFormat.greenShift).toBe(8)
    expect(init.pixelFormat.blueShift).toBe(16)
  })
})

describe("client messages", () => {
  it("builds the exact SetPixelFormat bytes", () => {
    const request = setPixelFormatRequest()
    expect(request.length).toBe(20)
    expect(Array.from(request)).toEqual([
      0, 0, 0, 0,
      32, 24, 0, 1,
      0, 255, 0, 255, 0, 255,
      0, 8, 16, 0, 0, 0,
    ])
  })

  it("builds the exact FramebufferUpdateRequest bytes", () => {
    const request = framebufferUpdateRequest(true, 1, 2, 640, 480)
    expect(request.length).toBe(10)
    expect(Array.from(request)).toEqual([3, 1, 0, 1, 0, 2, 2, 128, 1, 224])
  })

  it("builds the exact KeyEvent bytes", () => {
    const event = keyEvent(true, 0x61)
    expect(event.length).toBe(8)
    expect(Array.from(event)).toEqual([4, 1, 0, 0, 0, 0, 0, 0x61])
  })

  it("builds the exact PointerEvent bytes", () => {
    const event = pointerEvent(1, 0x0102, 0x0304)
    expect(event.length).toBe(6)
    expect(Array.from(event)).toEqual([5, 1, 1, 2, 3, 4])
  })
})

describe("framebuffer update", () => {
  /** One update with a 2x1 rectangle and a 1x2 rectangle. */
  function twoRects(): Uint8Array {
    return bytes(
      0, 0, 0, 2,
      0, 1, 0, 2, 0, 2, 0, 1, 0, 0, 0, 0,
      ...pixel(0x11, 0x22, 0x33),
      ...pixel(0x44, 0x55, 0x66),
      0, 3, 0, 4, 0, 1, 0, 2, 0, 0, 0, 0,
      ...pixel(0xaa, 0xbb, 0xcc),
      ...pixel(0xdd, 0xee, 0xff),
    )
  }

  it("decodes two Raw rectangles with the right geometry", () => {
    const rects = parseFramebufferUpdate(twoRects())
    expect(rects).toHaveLength(2)
    expect(rects[0]).toMatchObject({ x: 1, y: 2, width: 2, height: 1 })
    expect(Array.from(rects[0]?.pixels ?? [])).toEqual([
      0x11, 0x22, 0x33, 0x00, 0x44, 0x55, 0x66, 0x00,
    ])
    expect(rects[1]).toMatchObject({ x: 3, y: 4, width: 1, height: 2 })
    expect(Array.from(rects[1]?.pixels ?? [])).toEqual([
      0xaa, 0xbb, 0xcc, 0x00, 0xdd, 0xee, 0xff, 0x00,
    ])
  })

  it("reports the length of a partial frame as null", () => {
    const full = twoRects()
    expect(framebufferUpdateLength(full.subarray(0, 10))).toBeNull()
    expect(framebufferUpdateLength(full)).toBe(full.length)
  })

  it("refuses encoding 5 with an error that names it", () => {
    const hextile = bytes(
      0, 0, 0, 1,
      0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 5,
    )
    expect(() => parseFramebufferUpdate(hextile)).toThrow(/5/)
  })
})

describe("pixel conversion", () => {
  it("converts one known pixel to RGBA", () => {
    const rgba = toRgba(bytes(0x11, 0x22, 0x33, 0x00), 1, 1)
    expect(Array.from(rgba)).toEqual([0x11, 0x22, 0x33, 255])
  })

  it("converts two pixels in order", () => {
    const rgba = toRgba(
      bytes(0x11, 0x22, 0x33, 0x00, 0x01, 0x02, 0x03, 0x00),
      2,
      1,
    )
    expect(Array.from(rgba)).toEqual([
      0x11, 0x22, 0x33, 255, 0x01, 0x02, 0x03, 255,
    ])
  })
})
