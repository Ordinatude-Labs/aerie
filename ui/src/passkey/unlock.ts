import {
  PASSKEY_ERROR_CODE,
  PASSKEY_PURPOSE,
  PasskeyFailure,
} from './types'
import type { PasskeyUnlockOptions, UnlockRequest } from './types'
import {
  challengeToBytes,
  credentialFailure,
  isAssertionResponse,
  isPublicKeyCredential,
} from './ceremony'
import { fromHex, toHex, utf8Decode } from './encoding'

/**
 * Signs the hub challenge with a passkey and returns the unlock request.
 *
 * The `client_data_json` value is the exact UTF-8 text from the browser. The
 * hub hashes that text again, so the function does not parse or re-serialize
 * the JSON.
 *
 * @param options - The credential id, the challenge, and the PRF salt.
 * @returns The object to save as a JSON file for `passkey-unlock`.
 * @throws {PasskeyFailure} When the browser rejects the call or the results are bad.
 */
export async function unlockPasskey(
  options: PasskeyUnlockOptions,
): Promise<UnlockRequest> {
  if (navigator.credentials == null) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.UNSUPPORTED_BROWSER,
      'this browser has no WebAuthn credential support',
    )
  }
  const challenge = challengeToBytes(options.challenge, PASSKEY_PURPOSE.UNLOCK)
  const credentialId = fromHex(options.credentialIdHex)
  if (credentialId.length === 0) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.NO_CREDENTIAL,
      'the credential id is empty',
    )
  }
  const publicKey: PublicKeyCredentialRequestOptions = {
    challenge,
    allowCredentials: [{ id: credentialId, type: 'public-key' }],
    userVerification: 'required',
    extensions: { prf: { eval: { first: options.prfSalt } } },
  }

  let found: Credential | null
  try {
    found = await navigator.credentials.get({ publicKey })
  }
  catch (error: unknown) {
    throw credentialFailure(error, 'get')
  }
  if (found == null) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.NO_CREDENTIAL,
      'the browser returned no credential for the assertion',
    )
  }
  if (!isPublicKeyCredential(found)) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.CREDENTIAL_GET_FAILED,
      'the browser returned a credential that is not a public key credential',
    )
  }
  if (!isAssertionResponse(found.response)) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.CREDENTIAL_GET_FAILED,
      'the browser returned no assertion response',
    )
  }
  return {
    credential_id_hex: toHex(found.rawId),
    authenticator_data_hex: toHex(found.response.authenticatorData),
    client_data_json: utf8Decode(found.response.clientDataJSON),
    signature_hex: toHex(found.response.signature),
  }
}
