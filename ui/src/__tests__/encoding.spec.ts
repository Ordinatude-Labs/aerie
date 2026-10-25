import { describe, expect, it } from 'vitest'
import {
  fromHex,
  randomBytes,
  toBase64Url,
  toHex,
  utf8Decode,
} from '../passkey/encoding'
import { PASSKEY_ERROR_CODE } from '../passkey/types'
import { arrayBufferOfHex, errorCode } from './passkeyFixtures'

describe('hex encoding', () => {
  it('converts bytes to lowercase hex', () => {
    expect(toHex(new Uint8Array([0x00, 0x0f, 0xa5, 0xff]))).toBe('000fa5ff')
  })

  it('converts an ArrayBuffer to hex', () => {
    expect(toHex(new Uint8Array([0xde, 0xad]).buffer)).toBe('dead')
  })

  it('round trips bytes', () => {
    const bytes = new Uint8Array([0x00, 0x01, 0x7f, 0x80, 0xff])
    expect(toHex(fromHex(toHex(bytes)))).toBe('00017f80ff')
  })

  it('accepts uppercase hex', () => {
    expect(toHex(fromHex('DEADBEEF'))).toBe('deadbeef')
  })

  it('accepts an empty string', () => {
    expect(fromHex('').length).toBe(0)
  })

  it('rejects an odd-length string with a typed error', () => {
    expect(errorCode(() => fromHex('abc'))).toBe(
      PASSKEY_ERROR_CODE.ODD_HEX_LENGTH,
    )
  })

  it('rejects a non-hex character with a typed error', () => {
    expect(errorCode(() => fromHex('zz'))).toBe(
      PASSKEY_ERROR_CODE.INVALID_HEX,
    )
  })

  it('never returns a partial result for bad input', () => {
    expect(errorCode(() => fromHex('00g0'))).toBe(
      PASSKEY_ERROR_CODE.INVALID_HEX,
    )
  })
})

describe('base64url encoding', () => {
  it('uses the URL alphabet and no padding', () => {
    expect(toBase64Url(new Uint8Array([0xfb, 0xff]))).toBe('-_8')
  })
})

describe('random bytes', () => {
  it('returns the requested length', () => {
    expect(randomBytes(32).length).toBe(32)
  })

  it('returns different values for two calls', () => {
    expect(toHex(randomBytes(32))).not.toBe(toHex(randomBytes(32)))
  })
})

describe('utf8 decoding', () => {
  it('returns the exact text', () => {
    const bytes = new TextEncoder().encode('{"type":"webauthn.get"}')
    expect(utf8Decode(arrayBufferOfHex(toHex(bytes)))).toBe(
      '{"type":"webauthn.get"}',
    )
  })
})
