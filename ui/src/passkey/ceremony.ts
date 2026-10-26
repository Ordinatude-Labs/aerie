import {
  PASSKEY_ERROR_CODE,
  PasskeyFailure,
} from './types'
import type { PasskeyChallenge, PasskeyPurpose } from './types'
import { fromHex } from './encoding'

const CHALLENGE_HEX_LENGTH = 64

/**
 * Validates a hub challenge and returns its bytes.
 *
 * @param challenge - The challenge from the hub.
 * @param expected - The purpose that this ceremony needs.
 * @returns The challenge bytes.
 * @throws {PasskeyFailure} With `challenge_purpose_mismatch` or `challenge_invalid`.
 */
export function challengeToBytes(
  challenge: PasskeyChallenge,
  expected: PasskeyPurpose,
): Uint8Array<ArrayBuffer> {
  if (challenge.purpose !== expected) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.CHALLENGE_PURPOSE_MISMATCH,
      `the challenge is for ${challenge.purpose}; this ceremony needs ${expected}`,
    )
  }
  if (challenge.hex.length !== CHALLENGE_HEX_LENGTH) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.CHALLENGE_INVALID,
      `the challenge has ${challenge.hex.length} hex characters; 64 are necessary`,
    )
  }
  return fromHex(challenge.hex)
}

/**
 * Checks that a credential is a public key credential.
 *
 * @param credential - The value from the credential call.
 * @returns True when the value has the public key shape.
 */
export function isPublicKeyCredential(
  credential: Credential,
): credential is PublicKeyCredential {
  return (
    credential.type === 'public-key'
    && 'rawId' in credential
    && 'response' in credential
    && 'getClientExtensionResults' in credential
  )
}

/**
 * Checks that a response is an attestation response.
 *
 * @param response - The credential response.
 * @returns True when the response holds an attestation object.
 */
export function isAttestationResponse(
  response: AuthenticatorResponse,
): response is AuthenticatorAttestationResponse {
  return 'attestationObject' in response && 'getPublicKey' in response
}

/**
 * Checks that a response is an assertion response.
 *
 * @param response - The credential response.
 * @returns True when the response holds authenticator data and a signature.
 */
export function isAssertionResponse(
  response: AuthenticatorResponse,
): response is AuthenticatorAssertionResponse {
  return 'authenticatorData' in response && 'signature' in response
}

/**
 * Maps a rejected credential call to a typed error.
 *
 * @param error - The value from the rejected promise.
 * @param stage - The call that failed.
 * @returns The typed error. The caller throws it.
 */
export function credentialFailure(
  error: unknown,
  stage: 'create' | 'get',
): PasskeyFailure {
  if (error instanceof PasskeyFailure) {
    return error
  }
  if (error instanceof DOMException && error.name === 'NotAllowedError') {
    return new PasskeyFailure(
      PASSKEY_ERROR_CODE.USER_CANCELLED,
      'the user cancelled the passkey prompt or the operation timed out',
      { cause: error },
    )
  }
  const code = stage === 'create'
    ? PASSKEY_ERROR_CODE.CREDENTIAL_CREATE_FAILED
    : PASSKEY_ERROR_CODE.CREDENTIAL_GET_FAILED
  const name = error instanceof Error ? error.name : 'unknown error'
  return new PasskeyFailure(
    code,
    `the browser rejected the passkey ${stage} call: ${name}`,
    { cause: error },
  )
}
