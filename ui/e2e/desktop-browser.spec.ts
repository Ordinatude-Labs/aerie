import { expect, test } from '@playwright/test'
import type { Page } from '@playwright/test'
import { statSync } from 'node:fs'

/**
 * The desktop browser check: a real browser draws a real picture.
 *
 * The page is the real application route, so it uses the real panel, the real
 * socket client in `src/desktop/session.ts`, and the real decoder in
 * `src/desktop/rfb.ts`. Nothing here is a copy and nothing is a mock. The check
 * connects to the hub's `GET /admin/desktop/<session>` route with the page's
 * own `Origin` and the ticket in `Sec-WebSocket-Protocol`, decodes each
 * `FramebufferUpdate` with `parseFramebufferUpdate` and `toRgba`, and draws each
 * whole frame with `ctx.putImageData`.
 *
 * The assertion is about pixels. A canvas that is blank, or that holds one
 * colour, fails, because that is the defect this check exists to catch. "The
 * socket opened" and "the page logged no error" are not enough.
 */

/** Read one required variable, or fail with a message that names it. */
function required(name: string): string {
  const value = process.env[name]
  if (value === undefined || value === '') {
    throw new Error(`${name} is not set; run scripts/desktop-browser-e2e.sh`)
  }
  return value
}

/** What one read of the canvas found. */
interface Pixels {
  width: number
  height: number
  /** The number of distinct RGBA colours in the canvas. */
  distinct: number
  /** True when every pixel holds the same RGBA value. */
  identical: boolean
  /** The share of the canvas that the most common colour covers, in percent. */
  dominantShare: number
}

/** Read the canvas and count its distinct colours in the page. */
async function readPixels(page: Page): Promise<Pixels> {
  return page.evaluate(() => {
    const canvas = document.querySelector<HTMLCanvasElement>(
      '[data-test="desktop-canvas"]',
    )
    if (canvas === null) {
      throw new Error('the page has no desktop canvas')
    }
    const context = canvas.getContext('2d')
    if (context === null) {
      throw new Error('the desktop canvas has no 2d context')
    }
    const { width, height } = canvas
    const data = context.getImageData(0, 0, width, height).data
    const counts = new Map<number, number>()
    let first = -1
    let identical = true
    for (let offset = 0; offset < data.length; offset += 4) {
      const red = data[offset] ?? 0
      const green = data[offset + 1] ?? 0
      const blue = data[offset + 2] ?? 0
      const alpha = data[offset + 3] ?? 0
      const colour = ((red << 24) | (green << 16) | (blue << 8) | alpha) >>> 0
      if (first === -1) {
        first = colour
      } else if (colour !== first) {
        identical = false
      }
      counts.set(colour, (counts.get(colour) ?? 0) + 1)
    }
    let most = 0
    for (const count of counts.values()) {
      if (count > most) {
        most = count
      }
    }
    return {
      width,
      height,
      distinct: counts.size,
      identical,
      dominantShare: width * height === 0 ? 0 : (most / (width * height)) * 100,
    }
  })
}

const base = required('AERIE_DESKTOP_URL')
const session = required('AERIE_DESKTOP_SESSION')
const ticket = required('AERIE_DESKTOP_TICKET')
const screenshotPath = required('AERIE_DESKTOP_SHOT')

test('the browser client draws a picture from the desktop stream', async ({
  page,
}) => {
  // The ticket is a bearer credential. It goes into the page and nowhere else:
  // not into the URL, not into a log, and not into the screenshot.
  const problems: string[] = []
  page.on('pageerror', (error: Error) => {
    problems.push(`page error: ${error.message}`)
  })
  page.on('console', (message) => {
    if (message.type() === 'error') {
      problems.push(`console error: ${message.text()}`)
    }
  })

  await page.goto(`${base}/desktop/${encodeURIComponent(session)}`)
  await expect(page.locator('[data-test="desktop-canvas"]')).toBeVisible()

  // The ticket is set through the page and not through a locator on purpose: a
  // Playwright call log echoes the value it typed, and this value must never
  // reach a log. An evaluate error reports the failure and not the argument.
  await page.evaluate((value) => {
    const input = document.querySelector('[data-test="desktop-ticket"] input')
    if (!(input instanceof HTMLInputElement)) {
      throw new TypeError('the page has no ticket input')
    }
    input.value = value
    input.dispatchEvent(new Event('input', { bubbles: true }))
  }, ticket)
  await page.locator('[data-test="desktop-connect"]').click()

  // The panel reports "connected" from the first `onFrame`, so this waits for a
  // decoded frame and not only for an open socket.
  await expect(page.locator('[data-test="desktop-connected"]')).toBeVisible()

  // The first frame is a full update, but a desktop that is still starting can
  // paint in more than one update. Wait for a settled picture before the read
  // that decides the outcome, then assert the floor.
  let pixels = await readPixels(page)
  const deadline = Date.now() + 60_000
  while (pixels.distinct < 8 && Date.now() < deadline) {
    await page.waitForTimeout(500)
    pixels = await readPixels(page)
  }

  console.log(
    `pixels: ${pixels.width}x${pixels.height}, ${pixels.distinct} distinct colours, ` +
      `the most common covers ${pixels.dominantShare.toFixed(1)} percent`,
  )
  if (problems.length > 0) {
    console.log(`page problems: ${problems.join('; ')}`)
  }

  // The decode covers the whole canvas, so an empty or single-colour read means
  // that nothing was drawn, whatever the socket did.
  expect(pixels.width, 'the canvas has no width').toBeGreaterThan(0)
  expect(pixels.height, 'the canvas has no height').toBeGreaterThan(0)
  expect(
    pixels.identical,
    'every pixel in the canvas has the same RGBA value, so it is blank',
  ).toBe(false)
  expect(
    pixels.distinct,
    'the canvas holds one colour, so it is a filled rectangle and not a picture',
  ).toBeGreaterThan(1)

  await page.screenshot({ path: screenshotPath, fullPage: true })
  const size = statSync(screenshotPath).size
  expect(size, 'the screenshot is empty').toBeGreaterThan(0)
  console.log(`screenshot: ${screenshotPath} (${size} bytes)`)
})
