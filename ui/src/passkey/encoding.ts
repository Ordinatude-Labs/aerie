import { PASSKEY_ERROR_CODE, PasskeyFailure } from './types'

const HEX_PATTERN = /^[0-9a-fA-F]*$/

/** Returns the bytes of a buffer or a view. */
function asBytes(bytes: ArrayBuffer | Uint8Array): Uint8Array {
  if (bytes instanceof Uint8Array) {
    return bytes
  }
  return new Uint8Array(bytes)
}

/**
 * Converts bytes to lowercase hex.
 *
 * @param bytes - The bytes to convert.
 * @returns The hex text.
 */
export function toHex(bytes: ArrayBuffer | Uint8Array): string {
  let out = ''
  for (const byte of asBytes(bytes)) {
    out += byte.toString(16).padStart(2, '0')
  }
  return out
}

/**
 * Converts hex text to bytes.
 *
 * @param hex - The hex text. The length must be even.
 * @returns The bytes.
 * @throws {PasskeyFailure} With `odd_hex_length` or `invalid_hex`.
 */
export function fromHex(hex: string): Uint8Array<ArrayBuffer> {
  if (hex.length % 2 !== 0) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.ODD_HEX_LENGTH,
      `hex text has ${hex.length} characters; the length must be even`,
    )
  }
  if (!HEX_PATTERN.test(hex)) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.INVALID_HEX,
      'hex text has a character that is not 0-9, a-f, or A-F',
    )
  }
  const out = new Uint8Array(hex.length / 2)
  for (let index = 0; index < out.length; index += 1) {
    out[index] = Number.parseInt(hex.slice(index * 2, index * 2 + 2), 16)
  }
  return out
}

/**
 * Returns bytes as base64url text, without padding.
 *
 * The WebAuthn API uses base64url for the challenge and the user handle.
 *
 * @param bytes - The bytes to convert.
 * @returns The base64url text.
 */
export function toBase64Url(bytes: Uint8Array): string {
  let binary = ''
  for (const byte of bytes) {
    binary += String.fromCodePoint(byte)
  }
  return btoa(binary).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '')
}

/**
 * Returns 32 random bytes from the browser crypto source.
 *
 * @param length - The number of bytes.
 * @returns The random bytes.
 * @throws {PasskeyFailure} With `unsupported_browser` when crypto is absent.
 */
export function randomBytes(length: number): Uint8Array<ArrayBuffer> {
  const source = globalThis.crypto
  if (source == null) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.UNSUPPORTED_BROWSER,
      'this browser has no crypto source',
    )
  }
  return source.getRandomValues(new Uint8Array(length))
}

/**
 * Decodes UTF-8 bytes to text.
 *
 * @param bytes - The UTF-8 bytes.
 * @returns The text.
 * @throws {PasskeyFailure} With `invalid_client_data` when the bytes are not UTF-8.
 */
export function utf8Decode(bytes: ArrayBuffer): string {
  try {
    return new TextDecoder('utf-8', { fatal: true }).decode(bytes)
  }
  catch (error: unknown) {
    throw new PasskeyFailure(
      PASSKEY_ERROR_CODE.INVALID_CLIENT_DATA,
      'client data is not valid UTF-8',
      { cause: error },
    )
  }
}
