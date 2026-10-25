import {
  PASSKEY_ERROR_CODE,
  PASSKEY_PURPOSE,
  PasskeyFailure,
} from './types'
import type { EnrolmentRequest, PasskeyEnrolOptions } from './types'
import {
  challengeToBytes,
  credentialFailure,
  isAttestationResponse,
  isPublicKeyCredential,
} from './ceremony'
import { randomBytes, toHex } from './encoding'
import { coseKeyToHex } from './cose'
import { extractPrfOutput } from './prf'

const USER_HANDLE_BYTES = 32
const DEFAULT_RP_NAME = 'Aerie'

/**
 * Creates a passkey and returns the enrolment request for the hub.
 *
 * The credential is discoverable and needs user verification. The PRF
 * extension evaluates the salt from the options.
 *
 * @param options - The label, the relying party, the challenge, and the salt.
 * @returns The object to save as a JSON file for `passkey-enrol`.
 * @throws {PasskeyFailure} When the browser rejects the call or the results are bad.
 */
export async function enrolPasskey(
  options: PasskeyEnrolOptions,
): Promise<EnrolmentRequest> {
  if (navigator.credentials == null) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.UNSUPPORTED_BROWSER,
      'this browser has no WebAuthn credential support',
    )
  }
  const challenge = challengeToBytes(options.challenge, PASSKEY_PURPOSE.ENROL)
  const userHandle = randomBytes(USER_HANDLE_BYTES)
  const publicKey: PublicKeyCredentialCreationOptions = {
    challenge,
    rp: {
      id: options.rpId,
      name: options.rpName ?? DEFAULT_RP_NAME,
    },
    user: {
      id: userHandle,
      name: options.label,
      displayName: options.label,
    },
    pubKeyCredParams: [
      { type: 'public-key', alg: -7 },
      { type: 'public-key', alg: -8 },
    ],
    authenticatorSelection: {
      residentKey: 'required',
      userVerification: 'required',
    },
    extensions: { prf: { eval: { first: options.prfSalt } } },
    attestation: 'none',
  }

  let created: Credential | null
  try {
    created = await navigator.credentials.create({ publicKey })
  }
  catch (error: unknown) {
    throw credentialFailure(error, 'create')
  }
  if (created == null) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.NO_CREDENTIAL,
      'the browser returned no credential for the enrolment',
    )
  }
  if (!isPublicKeyCredential(created)) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.CREDENTIAL_CREATE_FAILED,
      'the browser returned a credential that is not a public key credential',
    )
  }
  if (!isAttestationResponse(created.response)) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.CREDENTIAL_CREATE_FAILED,
      'the browser returned no attestation response',
    )
  }
  const publicKeyBytes = created.response.getPublicKey()
  if (publicKeyBytes == null) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.CREDENTIAL_CREATE_FAILED,
      'the browser returned no public key',
    )
  }
  return {
    label: options.label,
    rp_id: options.rpId,
    credential_id_hex: toHex(created.rawId),
    cose_key_hex: coseKeyToHex(publicKeyBytes),
    prf_salt_hex: toHex(options.prfSalt),
    prf_output_hex: toHex(extractPrfOutput(created)),
  }
}
