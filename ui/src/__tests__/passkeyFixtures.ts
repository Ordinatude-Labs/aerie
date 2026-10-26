import { PasskeyFailure } from '../passkey/types'
import { fromHex, toBase64Url } from '../passkey/encoding'

/** A real P-256 COSE key, in canonical label order. */
export const P256_COSE_HEX
  = 'a5010203262001215820d4cabb3b09b3088d44dd6ecfa18b235f8abbd54cafd0974e896694f56ef1a77b'
    + '22582031201bdffc56785f616da88f5e4e3658dcf41055d14b37e92168ce4f758188f9'

/** The DER SPKI form of the same P-256 key, as a browser returns it. */
export const P256_SPKI_HEX
  = '3059301306072a8648ce3d020106082a8648ce3d030107034200'
    + '04d4cabb3b09b3088d44dd6ecfa18b235f8abbd54cafd0974e896694f56ef1a77b'
    + '31201bdffc56785f616da88f5e4e3658dcf41055d14b37e92168ce4f758188f9'

/** A real Ed25519 COSE key. */
export const ED25519_COSE_HEX
  = 'a40101032720062158205be3595787ff244db72f5faef7407c0f7535a8909b239f96e94ecb1adbdb87f7'

/** The DER SPKI form of the same Ed25519 key. */
export const ED25519_SPKI_HEX
  = '302a300506032b65700321005be3595787ff244db72f5faef7407c0f7535a8909b239f96e94ecb1adbdb87f7'

/** A COSE map with algorithm -257 and no other fields. */
export const UNSUPPORTED_COSE_HEX = 'a2010203390100'

/** A deterministic 32-byte PRF output fixture. */
export const PRF_OUTPUT_HEX
  = 'a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90'

/** A deterministic 32-byte PRF salt fixture. */
export const PRF_SALT_HEX
  = '0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20'

/** A 64-character challenge fixture. */
export const CHALLENGE_HEX = 'ab'.repeat(32)

/** A 16-byte credential id fixture. */
export const CREDENTIAL_ID_HEX = '00112233445566778899aabbccddeeff'

/** A deterministic 32-byte signature fixture. */
export const SIGNATURE_HEX = '5a'.repeat(64)

/** A deterministic 37-byte authenticator data fixture. */
export const AUTHENTICATOR_DATA_HEX = '5c'.repeat(37)

/** Exact client data text, with a space that a re-serialization would remove. */
export const CLIENT_DATA_JSON
  = '{ "type": "webauthn.get", "challenge": "abab", "origin": "http://localhost:8787", "crossOrigin": false }'

/** Copies bytes into a new ArrayBuffer. */
export function arrayBufferOf(bytes: Uint8Array): ArrayBuffer {
  const out = new ArrayBuffer(bytes.length)
  new Uint8Array(out).set(bytes)
  return out
}

/** Copies hex text into a new ArrayBuffer. */
export function arrayBufferOfHex(hex: string): ArrayBuffer {
  return arrayBufferOf(fromHex(hex))
}

/** Returns the bytes of a buffer source. */
export function bytesOf(value: BufferSource): Uint8Array {
  if (value instanceof ArrayBuffer) {
    return new Uint8Array(value)
  }
  return new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
}

/** Returns the code of the error that an action throws. */
export function errorCode(action: () => unknown): string {
  try {
    action()
  }
  catch (error: unknown) {
    if (error instanceof PasskeyFailure) {
      return error.code
    }
    if (error instanceof Error) {
      return `unexpected: ${error.message}`
    }
    return 'unexpected: not an error'
  }
  return 'no error'
}

/** Returns the code of the error that an async action throws. */
export async function asyncErrorCode(
  action: () => Promise<unknown>,
): Promise<string> {
  try {
    await action()
  }
  catch (error: unknown) {
    if (error instanceof PasskeyFailure) {
      return error.code
    }
    if (error instanceof Error) {
      return `unexpected: ${error.message}`
    }
    return 'unexpected: not an error'
  }
  return 'no error'
}

/** A credential that a test can put in the place of a browser credential. */
export class TestPublicKeyCredential implements PublicKeyCredential {
  readonly authenticatorAttachment: string | null = null
  readonly id: string
  readonly rawId: ArrayBuffer
  readonly response: AuthenticatorResponse
  readonly type: string = 'public-key'
  private readonly extensions: AuthenticationExtensionsClientOutputs

  constructor(
    rawId: Uint8Array,
    response: AuthenticatorResponse,
    extensions: AuthenticationExtensionsClientOutputs = {},
  ) {
    this.id = 'test-credential'
    this.rawId = arrayBufferOf(rawId)
    this.response = response
    this.extensions = extensions
  }

  getClientExtensionResults(): AuthenticationExtensionsClientOutputs {
    return this.extensions
  }

  /**
   * Returns the JSON form that the DOM interface requires.
   *
   * The tests never serialize a credential, so the body is a shape that
   * satisfies the type rather than a value that anything reads.
   *
   * @returns The registration response JSON.
   */
  toJSON(): RegistrationResponseJSON {
    return {
      id: this.id,
      rawId: toBase64Url(new Uint8Array(this.rawId)),
      type: 'public-key',
      clientExtensionResults: {},
      response: {
        clientDataJSON: '',
        attestationObject: '',
        transports: [],
        publicKeyAlgorithm: -7,
        publicKey: '',
        authenticatorData: '',
      },
    }
  }
}

/** An attestation response with a fixed public key. */
export class TestAttestationResponse implements AuthenticatorAttestationResponse {
  readonly attestationObject: ArrayBuffer = new ArrayBuffer(0)
  readonly clientDataJSON: ArrayBuffer = new ArrayBuffer(0)
  private readonly publicKey: ArrayBuffer | null

  constructor(publicKey: ArrayBuffer | null) {
    this.publicKey = publicKey
  }

  getAuthenticatorData(): ArrayBuffer {
    return new ArrayBuffer(0)
  }

  getPublicKey(): ArrayBuffer | null {
    return this.publicKey
  }

  getPublicKeyAlgorithm(): number {
    return -7
  }

  getTransports(): string[] {
    return ['internal']
  }
}

/** An assertion response with fixed bytes. */
export class TestAssertionResponse implements AuthenticatorAssertionResponse {
  readonly authenticatorData: ArrayBuffer
  readonly clientDataJSON: ArrayBuffer
  readonly signature: ArrayBuffer
  readonly userHandle: ArrayBuffer | null = null

  constructor(
    authenticatorData: ArrayBuffer,
    clientDataJSON: ArrayBuffer,
    signature: ArrayBuffer,
  ) {
    this.authenticatorData = authenticatorData
    this.clientDataJSON = clientDataJSON
    this.signature = signature
  }
}
