import { afterEach, describe, expect, it, vi } from 'vitest'
import type { Mock } from 'vitest'
import { enrolPasskey } from '../passkey/enrol'
import { PASSKEY_ERROR_CODE } from '../passkey/types'
import type { PasskeyEnrolOptions } from '../passkey/types'
import { fromHex, toHex } from '../passkey/encoding'
import {
  CHALLENGE_HEX,
  CREDENTIAL_ID_HEX,
  P256_COSE_HEX,
  P256_SPKI_HEX,
  PRF_OUTPUT_HEX,
  PRF_SALT_HEX,
  TestAttestationResponse,
  TestPublicKeyCredential,
  arrayBufferOfHex,
  asyncErrorCode,
  bytesOf,
} from './passkeyFixtures'

type CreateSignature = (
  options: CredentialCreationOptions,
) => Promise<Credential | null>

type GetSignature = (
  options: CredentialRequestOptions,
) => Promise<Credential | null>

function options(): PasskeyEnrolOptions {
  return {
    label: 'work laptop',
    rpId: 'localhost',
    challenge: { purpose: 'enrol', hex: CHALLENGE_HEX },
    prfSalt: fromHex(PRF_SALT_HEX),
  }
}

function credential(): TestPublicKeyCredential {
  return new TestPublicKeyCredential(
    fromHex(CREDENTIAL_ID_HEX),
    new TestAttestationResponse(arrayBufferOfHex(P256_SPKI_HEX)),
    {
      prf: {
        enabled: true,
        results: { first: arrayBufferOfHex(PRF_OUTPUT_HEX) },
      },
    },
  )
}

function stubCredentials(): {
  create: Mock<CreateSignature>
  get: Mock<GetSignature>
} {
  const create = vi.fn<CreateSignature>()
  const get = vi.fn<GetSignature>()
  vi.stubGlobal('navigator', { credentials: { create, get } })
  return { create, get }
}

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('enrolPasskey', () => {
  it('returns the enrolment request that the hub needs', async () => {
    const { create } = stubCredentials()
    create.mockResolvedValue(credential())

    const request = await enrolPasskey(options())

    expect(request).toEqual({
      label: 'work laptop',
      rp_id: 'localhost',
      credential_id_hex: CREDENTIAL_ID_HEX,
      cose_key_hex: P256_COSE_HEX,
      prf_salt_hex: PRF_SALT_HEX,
      prf_output_hex: PRF_OUTPUT_HEX,
    })
  })

  it('asks for a discoverable credential and user verification', async () => {
    const { create } = stubCredentials()
    create.mockResolvedValue(credential())

    await enrolPasskey(options())

    const call = create.mock.calls[0]
    expect(call).toBeDefined()
    const publicKey = call?.[0].publicKey
    if (publicKey == null) {
      throw new Error('the test did not send creation options')
    }
    expect(publicKey.rp.id).toBe('localhost')
    expect(publicKey.rp.name).toBe('Aerie')
    expect(publicKey.authenticatorSelection).toEqual({
      residentKey: 'required',
      userVerification: 'required',
    })
    expect(publicKey.attestation).toBe('none')
    expect(toHex(bytesOf(publicKey.challenge))).toBe(CHALLENGE_HEX)
  })

  it('evaluates the PRF salt', async () => {
    const { create } = stubCredentials()
    create.mockResolvedValue(credential())

    await enrolPasskey(options())

    const publicKey = create.mock.calls[0]?.[0].publicKey
    const first = publicKey?.extensions?.prf?.eval?.first
    if (first == null) {
      throw new Error('the test did not send a PRF salt')
    }
    expect(toHex(bytesOf(first))).toBe(PRF_SALT_HEX)
  })

  it('uses a different 32-byte user id for each enrolment', async () => {
    const { create } = stubCredentials()
    create.mockResolvedValue(credential())

    await enrolPasskey(options())
    await enrolPasskey({ ...options(), label: 'second laptop' })

    const firstCall = create.mock.calls[0]?.[0].publicKey
    const secondCall = create.mock.calls[1]?.[0].publicKey
    if (firstCall == null || secondCall == null) {
      throw new Error('the test did not send creation options')
    }
    expect(bytesOf(firstCall.user.id).length).toBe(32)
    expect(toHex(bytesOf(firstCall.user.id)))
      .not.toBe(toHex(bytesOf(secondCall.user.id)))
  })

  it('maps a rejected credential call to a typed error', async () => {
    const { create } = stubCredentials()
    create.mockRejectedValue(new Error('the browser failed'))

    expect(await asyncErrorCode(() => enrolPasskey(options()))).toBe(
      PASSKEY_ERROR_CODE.CREDENTIAL_CREATE_FAILED,
    )
  })

  it('maps NotAllowedError to user_cancelled', async () => {
    const { create } = stubCredentials()
    create.mockRejectedValue(new DOMException('cancel', 'NotAllowedError'))

    expect(await asyncErrorCode(() => enrolPasskey(options()))).toBe(
      PASSKEY_ERROR_CODE.USER_CANCELLED,
    )
  })

  it('rejects a null credential', async () => {
    const { create } = stubCredentials()
    create.mockResolvedValue(null)

    expect(await asyncErrorCode(() => enrolPasskey(options()))).toBe(
      PASSKEY_ERROR_CODE.NO_CREDENTIAL,
    )
  })

  it('rejects a challenge for another purpose before the browser call', async () => {
    const { create } = stubCredentials()

    const bad = options()
    expect(
      await asyncErrorCode(() =>
        enrolPasskey({ ...bad, challenge: { purpose: 'unlock', hex: CHALLENGE_HEX } }),
      ),
    ).toBe(PASSKEY_ERROR_CODE.CHALLENGE_PURPOSE_MISMATCH)
    expect(create).not.toHaveBeenCalled()
  })

  it('rejects a challenge with the wrong length', async () => {
    const { create } = stubCredentials()

    expect(
      await asyncErrorCode(() =>
        enrolPasskey({
          ...options(),
          challenge: { purpose: 'enrol', hex: 'ab' },
        }),
      ),
    ).toBe(PASSKEY_ERROR_CODE.CHALLENGE_INVALID)
    expect(create).not.toHaveBeenCalled()
  })

  it('propagates a missing PRF result', async () => {
    const { create } = stubCredentials()
    create.mockResolvedValue(
      new TestPublicKeyCredential(
        fromHex(CREDENTIAL_ID_HEX),
        new TestAttestationResponse(arrayBufferOfHex(P256_SPKI_HEX)),
        { prf: { enabled: false } },
      ),
    )

    expect(await asyncErrorCode(() => enrolPasskey(options()))).toBe(
      PASSKEY_ERROR_CODE.PRF_MISSING,
    )
  })
})
