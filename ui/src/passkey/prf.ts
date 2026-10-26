import { PASSKEY_ERROR_CODE, PasskeyFailure } from './types'
import { randomBytes } from './encoding'

/** The first and optional second PRF output. */
export interface PrfValues {
  readonly first: ArrayBuffer | ArrayBufferView
  readonly second?: ArrayBuffer | ArrayBufferView
}

/** The extension results that the PRF extension writes. */
export interface PrfExtensionResults {
  readonly enabled?: boolean
  readonly results?: PrfValues
}

/** The top-level extension results that hold the PRF output. */
export interface PasskeyExtensionResults {
  readonly prf?: PrfExtensionResults
}

const PRF_OUTPUT_BYTES = 32

/**
 * Returns a new random salt for the PRF extension.
 *
 * @returns 32 random bytes.
 */
export function prfSalt(): Uint8Array<ArrayBuffer> {
  return randomBytes(PRF_OUTPUT_BYTES)
}

function bytesOf(value: ArrayBuffer | ArrayBufferView): Uint8Array {
  if (value instanceof ArrayBuffer) {
    return new Uint8Array(value)
  }
  return new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
}

/**
 * Reads the first PRF output from a credential.
 *
 * The browser puts the output at `prf.results.first` in the client extension
 * results.
 *
 * @param credential - The credential that the browser created or found.
 * @returns The 32-byte PRF output.
 * @throws {PasskeyFailure} With `prf_missing` or `prf_short`.
 */
export function extractPrfOutput(credential: PublicKeyCredential): Uint8Array {
  const extensions: PasskeyExtensionResults = credential.getClientExtensionResults()
  const first = extensions.prf?.results?.first
  if (first == null) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.PRF_MISSING,
      'the authenticator did not return a PRF result',
    )
  }
  const bytes = bytesOf(first)
  if (bytes.length !== PRF_OUTPUT_BYTES) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.PRF_SHORT,
      `the PRF result has ${bytes.length} bytes; 32 bytes are necessary`,
    )
  }
  return bytes
}
