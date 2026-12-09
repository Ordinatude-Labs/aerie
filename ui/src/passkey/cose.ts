import { PASSKEY_ERROR_CODE, PasskeyFailure } from './types'
import { toHex } from './encoding'

const COSE_KTY_EC2 = 2
const COSE_KTY_OKP = 1
const COSE_ALG_ES256 = -7
const COSE_ALG_EDDSA = -8
const COSE_CRV_P256 = 1
const COSE_CRV_ED25519 = 6

const DER_TAG_BIT_STRING = 0x03
const DER_TAG_OID = 0x06
const DER_TAG_SEQUENCE = 0x30

const OID_EC_PUBLIC_KEY = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]
const OID_P256 = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07]
const OID_ED25519 = [0x2b, 0x65, 0x70]

interface CborInteger {
  readonly kind: 'integer'
  readonly value: number
}

interface CborBytes {
  readonly kind: 'bytes'
  readonly value: Uint8Array
}

type CborValue = CborInteger | CborBytes

interface CborEntry {
  readonly key: number
  readonly value: CborValue
}

interface Cursor {
  offset: number
}

interface CoseKeyFacts {
  readonly kty: number
  readonly alg: number
  readonly crv: number
  readonly x: Uint8Array
  readonly y: Uint8Array | null
}

interface DerNode {
  readonly tag: number
  readonly value: Uint8Array
}

interface DerRead {
  readonly node: DerNode
  readonly next: number
}

function invalidCose(detail: string): PasskeyFailure<'invalid_cose_key'> {
  return new PasskeyFailure(
    PASSKEY_ERROR_CODE.INVALID_COSE_KEY,
    `the public key is not a valid COSE key: ${detail}`,
  )
}

function unsupportedAlgorithm(alg: number): PasskeyFailure<'unsupported_algorithm'> {
  return new PasskeyFailure(
    PASSKEY_ERROR_CODE.UNSUPPORTED_ALGORITHM,
    `COSE algorithm ${alg} is not supported; use ES256 (-7) or EdDSA (-8)`,
  )
}

function readByte(data: Uint8Array, cursor: Cursor): number {
  const byte = data[cursor.offset]
  if (byte == null) {
    throw invalidCose('the data ends before the value is complete')
  }
  cursor.offset += 1
  return byte
}

function readBytes(data: Uint8Array, cursor: Cursor, length: number): Uint8Array {
  if (length < 0 || cursor.offset + length > data.length) {
    throw invalidCose('the data ends before the value is complete')
  }
  const out = data.slice(cursor.offset, cursor.offset + length)
  cursor.offset += length
  return out
}

function readCborLength(data: Uint8Array, cursor: Cursor, additional: number): number {
  if (additional < 24) {
    return additional
  }
  if (additional === 24) {
    return readByte(data, cursor)
  }
  if (additional === 25) {
    const bytes = readBytes(data, cursor, 2)
    return (bytes[0] ?? 0) * 0x100 + (bytes[1] ?? 0)
  }
  if (additional === 26) {
    const bytes = readBytes(data, cursor, 4)
    return (
      (bytes[0] ?? 0) * 0x1000000
      + (bytes[1] ?? 0) * 0x10000
      + (bytes[2] ?? 0) * 0x100
      + (bytes[3] ?? 0)
    )
  }
  throw invalidCose('the CBOR length is too large or indefinite')
}

function readCborValue(data: Uint8Array, cursor: Cursor): CborValue {
  const initial = readByte(data, cursor)
  const major = initial >> 5
  const additional = initial & 0x1f
  const length = readCborLength(data, cursor, additional)
  if (major === 0) {
    return { kind: 'integer', value: length }
  }
  if (major === 1) {
    return { kind: 'integer', value: -1 - length }
  }
  if (major === 2) {
    return { kind: 'bytes', value: readBytes(data, cursor, length) }
  }
  throw invalidCose('only integers and byte strings are supported')
}

function readCborMap(data: Uint8Array): CborEntry[] {
  const cursor: Cursor = { offset: 0 }
  const initial = readByte(data, cursor)
  const major = initial >> 5
  if (major !== 5) {
    throw invalidCose('the top-level value is not a map')
  }
  const length = readCborLength(data, cursor, initial & 0x1f)
  const entries: CborEntry[] = []
  for (let index = 0; index < length; index += 1) {
    const key = readCborValue(data, cursor)
    if (key.kind !== 'integer') {
      throw invalidCose('a map key is not an integer')
    }
    entries.push({ key: key.value, value: readCborValue(data, cursor) })
  }
  if (cursor.offset !== data.length) {
    throw invalidCose('the data has bytes after the map')
  }
  return entries
}

function requireInteger(
  label: number,
  entries: CborEntry[],
): number {
  const entry = entries.find((item) => item.key === label)
  if (entry?.value.kind !== 'integer') {
    throw invalidCose(`the key map has no integer at label ${label}`)
  }
  return entry.value.value
}

function requireBytes(
  label: number,
  entries: CborEntry[],
): Uint8Array {
  const entry = entries.find((item) => item.key === label)
  if (entry?.value.kind !== 'bytes') {
    throw invalidCose(`the key map has no byte string at label ${label}`)
  }
  return entry.value.value
}

function readCoseFacts(entries: CborEntry[]): CoseKeyFacts {
  const kty = requireInteger(1, entries)
  const alg = requireInteger(3, entries)
  if (alg !== COSE_ALG_ES256 && alg !== COSE_ALG_EDDSA) {
    throw unsupportedAlgorithm(alg)
  }
  const crv = requireInteger(-1, entries)
  const x = requireBytes(-2, entries)
  const hasY = entries.some((item) => item.key === -3)
  const y = hasY ? requireBytes(-3, entries) : null
  return { kty, alg, crv, x, y }
}

function validateCoseFacts(facts: CoseKeyFacts): void {
  if (facts.alg !== COSE_ALG_ES256 && facts.alg !== COSE_ALG_EDDSA) {
    throw unsupportedAlgorithm(facts.alg)
  }
  if (facts.kty === COSE_KTY_EC2) {
    validateEc2Key(facts)
    return
  }
  if (facts.kty === COSE_KTY_OKP) {
    validateOkpKey(facts)
    return
  }
  throw invalidCose(`key type ${facts.kty} is not supported`)
}

function validateEc2Key(facts: CoseKeyFacts): void {
  if (facts.alg !== COSE_ALG_ES256) {
    throw invalidCose('key type EC2 needs algorithm ES256')
  }
  if (facts.crv !== COSE_CRV_P256) {
    throw invalidCose('EC2 keys must use curve P-256')
  }
  if (facts.x.length !== 32) {
    throw invalidCose('the P-256 x coordinate must be 32 bytes')
  }
  if (facts.y?.length !== 32) {
    throw invalidCose('the P-256 y coordinate must be 32 bytes')
  }
}

function validateOkpKey(facts: CoseKeyFacts): void {
  if (facts.alg !== COSE_ALG_EDDSA) {
    throw invalidCose('key type OKP needs algorithm EdDSA')
  }
  if (facts.crv !== COSE_CRV_ED25519) {
    throw invalidCose('OKP keys must use curve Ed25519')
  }
  if (facts.x.length !== 32) {
    throw invalidCose('the Ed25519 public key must be 32 bytes')
  }
}

function encodeCborInteger(value: number): number[] {
  if (value >= 0) {
    return value < 24 ? [value] : [0x18, value]
  }
  const magnitude = -1 - value
  return magnitude < 24 ? [0x20 + magnitude] : [0x38, magnitude]
}

function encodeCborBytes(value: Uint8Array): number[] {
  const header = value.length < 24
    ? [0x40 + value.length]
    : [0x58, value.length]
  return [...header, ...value]
}

function encodeCoseKey(facts: CoseKeyFacts): Uint8Array {
  const entries: number[][] = [
    encodeCborInteger(1),
    encodeCborInteger(facts.kty),
    encodeCborInteger(3),
    encodeCborInteger(facts.alg),
    encodeCborInteger(-1),
    encodeCborInteger(facts.crv),
    encodeCborInteger(-2),
    encodeCborBytes(facts.x),
  ]
  if (facts.y != null) {
    entries.push(encodeCborInteger(-3), encodeCborBytes(facts.y))
  }
  const mapSize = entries.length / 2
  const out = [0xa0 + mapSize]
  for (const entry of entries) {
    out.push(...entry)
  }
  return Uint8Array.from(out)
}

function readDerLength(data: Uint8Array, cursor: Cursor): number {
  const first = readByte(data, cursor)
  if ((first & 0x80) === 0) {
    return first
  }
  const count = first & 0x7f
  if (count === 0 || count > 2) {
    throw invalidCose('the DER length is not supported')
  }
  let length = 0
  for (let index = 0; index < count; index += 1) {
    length = length * 0x100 + readByte(data, cursor)
  }
  return length
}

function readDerNode(data: Uint8Array, offset: number): DerRead {
  const cursor: Cursor = { offset }
  const tag = readByte(data, cursor)
  const length = readDerLength(data, cursor)
  const value = readBytes(data, cursor, length)
  return { node: { tag, value }, next: cursor.offset }
}

function readDerChildren(data: Uint8Array): DerNode[] {
  const children: DerNode[] = []
  let offset = 0
  while (offset < data.length) {
    const read = readDerNode(data, offset)
    children.push(read.node)
    offset = read.next
  }
  return children
}

function sameBytes(left: Uint8Array, right: number[]): boolean {
  if (left.length !== right.length) {
    return false
  }
  return left.every((byte, index) => byte === right[index])
}

function readSpkiFacts(data: Uint8Array): CoseKeyFacts {
  const outer = readDerNode(data, 0)
  if (outer.node.tag !== DER_TAG_SEQUENCE || outer.next !== data.length) {
    throw invalidCose('the DER key is not one sequence')
  }
  const parts = readDerChildren(outer.node.value)
  const algorithm = parts[0]
  const subject = parts[1]
  if (algorithm?.tag !== DER_TAG_SEQUENCE) {
    throw invalidCose('the DER key has no algorithm sequence')
  }
  if (subject?.tag !== DER_TAG_BIT_STRING) {
    throw invalidCose('the DER key has no subject bit string')
  }
  const algorithmParts = readDerChildren(algorithm.value)
  const oid = algorithmParts[0]
  if (oid?.tag !== DER_TAG_OID) {
    throw invalidCose('the DER algorithm has no object identifier')
  }
  if (sameBytes(oid.value, OID_EC_PUBLIC_KEY)) {
    const curve = algorithmParts[1]
    if (curve?.tag !== DER_TAG_OID || !sameBytes(curve.value, OID_P256)) {
      throw unsupportedAlgorithm(-1)
    }
    if (subject.value.length !== 66 || subject.value[0] !== 0) {
      throw invalidCose('the P-256 subject bit string is malformed')
    }
    const point = subject.value.slice(1)
    if (point[0] !== 0x04 || point.length !== 65) {
      throw invalidCose('the P-256 public key is not an uncompressed point')
    }
    return {
      kty: COSE_KTY_EC2,
      alg: COSE_ALG_ES256,
      crv: COSE_CRV_P256,
      x: point.slice(1, 33),
      y: point.slice(33, 65),
    }
  }
  if (sameBytes(oid.value, OID_ED25519)) {
    if (subject.value.length !== 33 || subject.value[0] !== 0) {
      throw invalidCose('the Ed25519 subject bit string is malformed')
    }
    return {
      kty: COSE_KTY_OKP,
      alg: COSE_ALG_EDDSA,
      crv: COSE_CRV_ED25519,
      x: subject.value.slice(1),
      y: null,
    }
  }
  throw unsupportedAlgorithm(-1)
}

/**
 * Converts a public key to the canonical COSE key map that the hub expects.
 *
 * The browser returns a DER SPKI key from
 * `AuthenticatorAttestationResponse.getPublicKey()`.
 * The function also accepts a CBOR COSE key, as the hub stores it.
 *
 * @param publicKey - The DER SPKI key or the CBOR COSE key.
 * @returns The hex of the canonical COSE key map.
 * @throws {PasskeyFailure} With `invalid_cose_key` or `unsupported_algorithm`.
 */
export function coseKeyToHex(publicKey: ArrayBuffer): string {
  const bytes = new Uint8Array(publicKey)
  if (bytes.length === 0) {
    throw invalidCose('the key is empty')
  }
  const facts = bytes[0] === DER_TAG_SEQUENCE
    ? readSpkiFacts(bytes)
    : readCoseFacts(readCborMap(bytes))
  validateCoseFacts(facts)
  return toHex(encodeCoseKey(facts))
}
