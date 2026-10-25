import { afterEach, describe, expect, it, vi } from 'vitest'
import type { Mock } from 'vitest'
import { unlockPasskey } from '../passkey/unlock'
import { PASSKEY_ERROR_CODE } from '../passkey/types'
import type { PasskeyUnlockOptions } from '../passkey/types'
import { fromHex, toHex } from '../passkey/encoding'
import {
  AUTHENTICATOR_DATA_HEX,
  CHALLENGE_HEX,
  CLIENT_DATA_JSON,
  CREDENTIAL_ID_HEX,
  PRF_OUTPUT_HEX,
  PRF_SALT_HEX,
  SIGNATURE_HEX,
  TestAssertionResponse,
  TestPublicKeyCredential,
  arrayBufferOf,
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

function options(): PasskeyUnlockOptions {
  return {
    credentialIdHex: CREDENTIAL_ID_HEX,
    challenge: { purpose: 'unlock', hex: CHALLENGE_HEX },
    prfSalt: fromHex(PRF_SALT_HEX),
  }
}

function credential(): TestPublicKeyCredential {
  return new TestPublicKeyCredential(
    fromHex(CREDENTIAL_ID_HEX),
    new TestAssertionResponse(
      arrayBufferOfHex(AUTHENTICATOR_DATA_HEX),
      arrayBufferOf(new TextEncoder().encode(CLIENT_DATA_JSON)),
      arrayBufferOfHex(SIGNATURE_HEX),
    ),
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

describe('unlockPasskey', () => {
  it('returns the assertion request that the hub needs', async () => {
    const { get } = stubCredentials()
    get.mockResolvedValue(credential())

    const request = await unlockPasskey(options())

    expect(request).toEqual({
      credential_id_hex: CREDENTIAL_ID_HEX,
      authenticator_data_hex: AUTHENTICATOR_DATA_HEX,
      client_data_json: CLIENT_DATA_JSON,
      signature_hex: SIGNATURE_HEX,
    })
  })

  it('keeps the exact client data text', async () => {
    const { get } = stubCredentials()
    get.mockResolvedValue(credential())

    const request = await unlockPasskey(options())

    expect(request.client_data_json).toBe(CLIENT_DATA_JSON)
    expect(request.client_data_json).toContain('{ "type"')
  })

  it('allows only the stored credential', async () => {
    const { get } = stubCredentials()
    get.mockResolvedValue(credential())

    await unlockPasskey(options())

    const publicKey = get.mock.calls[0]?.[0].publicKey
    if (publicKey == null) {
      throw new Error('the test did not send request options')
    }
    expect(publicKey.allowCredentials).toHaveLength(1)
    const allowed = publicKey.allowCredentials?.[0]
    if (allowed == null) {
      throw new Error('the test did not send an allow list')
    }
    expect(allowed.type).toBe('public-key')
    expect(toHex(bytesOf(allowed.id))).toBe(CREDENTIAL_ID_HEX)
    expect(publicKey.userVerification).toBe('required')
    expect(toHex(bytesOf(publicKey.challenge))).toBe(CHALLENGE_HEX)
  })

  it('evaluates the PRF salt', async () => {
    const { get } = stubCredentials()
    get.mockResolvedValue(credential())

    await unlockPasskey(options())

    const first = get.mock.calls[0]?.[0].publicKey?.extensions?.prf?.eval?.first
    if (first == null) {
      throw new Error('the test did not send a PRF salt')
    }
    expect(toHex(bytesOf(first))).toBe(PRF_SALT_HEX)
  })

  it('maps a rejected credential call to a typed error', async () => {
    const { get } = stubCredentials()
    get.mockRejectedValue(new Error('the browser failed'))

    expect(await asyncErrorCode(() => unlockPasskey(options()))).toBe(
      PASSKEY_ERROR_CODE.CREDENTIAL_GET_FAILED,
    )
  })

  it('maps NotAllowedError to user_cancelled', async () => {
    const { get } = stubCredentials()
    get.mockRejectedValue(new DOMException('cancel', 'NotAllowedError'))

    expect(await asyncErrorCode(() => unlockPasskey(options()))).toBe(
      PASSKEY_ERROR_CODE.USER_CANCELLED,
    )
  })

  it('rejects a null credential', async () => {
    const { get } = stubCredentials()
    get.mockResolvedValue(null)

    expect(await asyncErrorCode(() => unlockPasskey(options()))).toBe(
      PASSKEY_ERROR_CODE.NO_CREDENTIAL,
    )
  })

  it('rejects a challenge for another purpose before the browser call', async () => {
    const { get } = stubCredentials()

    expect(
      await asyncErrorCode(() =>
        unlockPasskey({
          ...options(),
          challenge: { purpose: 'enrol', hex: CHALLENGE_HEX },
        }),
      ),
    ).toBe(PASSKEY_ERROR_CODE.CHALLENGE_PURPOSE_MISMATCH)
    expect(get).not.toHaveBeenCalled()
  })

  it('rejects an odd-length credential id', async () => {
    const { get } = stubCredentials()

    expect(
      await asyncErrorCode(() =>
        unlockPasskey({ ...options(), credentialIdHex: 'abc' }),
      ),
    ).toBe(PASSKEY_ERROR_CODE.ODD_HEX_LENGTH)
    expect(get).not.toHaveBeenCalled()
  })

  it('rejects a credential id with non-hex characters', async () => {
    const { get } = stubCredentials()

    expect(
      await asyncErrorCode(() =>
        unlockPasskey({ ...options(), credentialIdHex: 'zz' }),
      ),
    ).toBe(PASSKEY_ERROR_CODE.INVALID_HEX)
    expect(get).not.toHaveBeenCalled()
  })
})
