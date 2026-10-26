/** The ceremony that a challenge belongs to. */
export const PASSKEY_PURPOSE = {
  ENROL: 'enrol',
  UNLOCK: 'unlock',
} as const

/** A ceremony name. */
export type PasskeyPurpose =
  (typeof PASSKEY_PURPOSE)[keyof typeof PASSKEY_PURPOSE]

/** A single-use challenge that the hub issues. */
export interface PasskeyChallenge {
  readonly purpose: PasskeyPurpose
  readonly hex: string
  readonly ttlSeconds?: number
}

/** The body that `aerie-hub key passkey-enrol --json <file>` reads. */
export interface EnrolmentRequest {
  readonly label: string
  readonly rp_id: string
  readonly credential_id_hex: string
  readonly cose_key_hex: string
  readonly prf_salt_hex: string
  readonly prf_output_hex: string
}

/** The body that `aerie-hub key passkey-unlock --json <file>` reads. */
export interface UnlockRequest {
  readonly credential_id_hex: string
  readonly authenticator_data_hex: string
  readonly client_data_json: string
  readonly signature_hex: string
}

/** The input that the enrolment ceremony needs. */
export interface PasskeyEnrolOptions {
  readonly label: string
  readonly rpId: string
  readonly rpName?: string
  readonly challenge: PasskeyChallenge
  readonly prfSalt: Uint8Array<ArrayBuffer>
}

/** The input that the unlock ceremony needs. */
export interface PasskeyUnlockOptions {
  readonly credentialIdHex: string
  readonly challenge: PasskeyChallenge
  readonly prfSalt: Uint8Array<ArrayBuffer>
}

/** The machine-readable error codes. */
export const PASSKEY_ERROR_CODE = {
  INVALID_HEX: 'invalid_hex',
  ODD_HEX_LENGTH: 'odd_hex_length',
  INVALID_COSE_KEY: 'invalid_cose_key',
  UNSUPPORTED_ALGORITHM: 'unsupported_algorithm',
  PRF_MISSING: 'prf_missing',
  PRF_SHORT: 'prf_short',
  CHALLENGE_INVALID: 'challenge_invalid',
  CHALLENGE_PURPOSE_MISMATCH: 'challenge_purpose_mismatch',
  UNSUPPORTED_BROWSER: 'unsupported_browser',
  NO_CREDENTIAL: 'no_credential',
  CREDENTIAL_CREATE_FAILED: 'credential_create_failed',
  CREDENTIAL_GET_FAILED: 'credential_get_failed',
  USER_CANCELLED: 'user_cancelled',
  INVALID_CLIENT_DATA: 'invalid_client_data',
  CLIPBOARD_UNAVAILABLE: 'clipboard_unavailable',
} as const

/** A machine-readable error code. */
export type PasskeyErrorCode =
  (typeof PASSKEY_ERROR_CODE)[keyof typeof PASSKEY_ERROR_CODE]

/** An error with a stable code for callers and tests. */
export class PasskeyFailure<C extends PasskeyErrorCode = PasskeyErrorCode>
  extends Error {
  readonly code: C

  constructor(code: C, message: string, options?: ErrorOptions) {
    super(message, options)
    this.name = 'PasskeyFailure'
    this.code = code
  }
}

/** The union of the errors that this module throws. */
export type PasskeyError = {
  [C in PasskeyErrorCode]: PasskeyFailure<C>
}[PasskeyErrorCode]
