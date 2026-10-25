import { describe, expect, it } from 'vitest'
import { extractPrfOutput, prfSalt } from '../passkey/prf'
import { PASSKEY_ERROR_CODE } from '../passkey/types'
import { toHex } from '../passkey/encoding'
import {
  PRF_OUTPUT_HEX,
  TestAttestationResponse,
  TestPublicKeyCredential,
  arrayBufferOfHex,
  errorCode,
} from './passkeyFixtures'

function credentialWith(first: ArrayBuffer | null): TestPublicKeyCredential {
  const extensions = first == null
    ? { prf: { enabled: false } }
    : { prf: { enabled: true, results: { first } } }
  return new TestPublicKeyCredential(
    new Uint8Array([1, 2, 3, 4]),
    new TestAttestationResponse(null),
    extensions,
  )
}

describe('prfSalt', () => {
  it('returns 32 random bytes', () => {
    expect(prfSalt().length).toBe(32)
  })

  it('returns a new salt for each call', () => {
    expect(toHex(prfSalt())).not.toBe(toHex(prfSalt()))
  })
})

describe('extractPrfOutput', () => {
  it('returns the first result as bytes', () => {
    const credential = credentialWith(arrayBufferOfHex(PRF_OUTPUT_HEX))
    expect(toHex(extractPrfOutput(credential))).toBe(PRF_OUTPUT_HEX)
  })

  it('accepts a Uint8Array result', () => {
    const first = new Uint8Array(arrayBufferOfHex(PRF_OUTPUT_HEX))
    const credential = new TestPublicKeyCredential(
      new Uint8Array([1, 2, 3, 4]),
      new TestAttestationResponse(null),
      { prf: { results: { first } } },
    )
    expect(toHex(extractPrfOutput(credential))).toBe(PRF_OUTPUT_HEX)
  })

  it('rejects a credential without a PRF result', () => {
    expect(errorCode(() => extractPrfOutput(credentialWith(null)))).toBe(
      PASSKEY_ERROR_CODE.PRF_MISSING,
    )
  })

  it('rejects a PRF result that is not 32 bytes', () => {
    const short = arrayBufferOfHex('11'.repeat(16))
    expect(errorCode(() => extractPrfOutput(credentialWith(short)))).toBe(
      PASSKEY_ERROR_CODE.PRF_SHORT,
    )
  })
})
