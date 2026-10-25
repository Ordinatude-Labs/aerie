import { describe, expect, it } from 'vitest'
import { coseKeyToHex } from '../passkey/cose'
import { PASSKEY_ERROR_CODE } from '../passkey/types'
import {
  ED25519_COSE_HEX,
  ED25519_SPKI_HEX,
  P256_COSE_HEX,
  P256_SPKI_HEX,
  UNSUPPORTED_COSE_HEX,
  arrayBufferOfHex,
  errorCode,
} from './passkeyFixtures'

describe('coseKeyToHex', () => {
  it('returns the canonical bytes of a P-256 COSE key', () => {
    expect(coseKeyToHex(arrayBufferOfHex(P256_COSE_HEX))).toBe(P256_COSE_HEX)
  })

  it('returns the canonical bytes of an Ed25519 COSE key', () => {
    expect(coseKeyToHex(arrayBufferOfHex(ED25519_COSE_HEX))).toBe(
      ED25519_COSE_HEX,
    )
  })

  it('converts the P-256 DER SPKI key from the browser', () => {
    expect(coseKeyToHex(arrayBufferOfHex(P256_SPKI_HEX))).toBe(P256_COSE_HEX)
  })

  it('converts the Ed25519 DER SPKI key from the browser', () => {
    expect(coseKeyToHex(arrayBufferOfHex(ED25519_SPKI_HEX))).toBe(
      ED25519_COSE_HEX,
    )
  })

  it('rejects an unsupported algorithm', () => {
    expect(errorCode(() => coseKeyToHex(arrayBufferOfHex(UNSUPPORTED_COSE_HEX))))
      .toBe(PASSKEY_ERROR_CODE.UNSUPPORTED_ALGORITHM)
  })

  it('rejects an empty key', () => {
    expect(errorCode(() => coseKeyToHex(new ArrayBuffer(0)))).toBe(
      PASSKEY_ERROR_CODE.INVALID_COSE_KEY,
    )
  })

  it('rejects truncated CBOR', () => {
    expect(errorCode(() => coseKeyToHex(arrayBufferOfHex('a101')))).toBe(
      PASSKEY_ERROR_CODE.INVALID_COSE_KEY,
    )
  })

  it('rejects CBOR with bytes after the map', () => {
    expect(
      errorCode(() => coseKeyToHex(arrayBufferOfHex(`${P256_COSE_HEX}00`))),
    ).toBe(PASSKEY_ERROR_CODE.INVALID_COSE_KEY)
  })

  it('rejects a P-256 key with a short x coordinate', () => {
    const shortX = 'a5010203262001215810'
      + '00'.repeat(16)
      + '225820'
      + '11'.repeat(32)
    expect(errorCode(() => coseKeyToHex(arrayBufferOfHex(shortX)))).toBe(
      PASSKEY_ERROR_CODE.INVALID_COSE_KEY,
    )
  })

  it('rejects a key type and algorithm mismatch', () => {
    const mismatch = 'a4010203272006215820' + '22'.repeat(32)
    expect(errorCode(() => coseKeyToHex(arrayBufferOfHex(mismatch)))).toBe(
      PASSKEY_ERROR_CODE.INVALID_COSE_KEY,
    )
  })
})
