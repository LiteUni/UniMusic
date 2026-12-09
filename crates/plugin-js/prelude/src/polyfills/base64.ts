const base64Alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'
const base64StripPattern = /[\s=]/gu
const base64Lookup = new Uint8Array(256)
base64Lookup.fill(255)
for (let index = 0; index < base64Alphabet.length; index += 1) {
  const code = base64Alphabet.codePointAt(index)
  if (code !== undefined) {
    base64Lookup[code] = index
  }
}

function lookupSextet(input: string, index: number): number {
  const code = input.codePointAt(index)
  if (code === undefined) {
    return 0
  }
  return base64Lookup[code] ?? 0
}

export function decodeBase64Bytes(input: string): Uint8Array {
  const clean = input.replaceAll(base64StripPattern, '')
  const { length } = clean
  const output = new Uint8Array((length * 3) >> 2)
  let writeOffset = 0
  for (let index = 0; index < length; index += 4) {
    const firstSextet = lookupSextet(clean, index)
    const secondSextet = lookupSextet(clean, index + 1)
    const thirdSextet = index + 2 < length ? lookupSextet(clean, index + 2) : 0
    const fourthSextet = index + 3 < length ? lookupSextet(clean, index + 3) : 0
    output[writeOffset] = (firstSextet << 2) | (secondSextet >> 4)
    writeOffset += 1
    if (index + 2 < length) {
      output[writeOffset] = ((secondSextet & 15) << 4) | (thirdSextet >> 2)
      writeOffset += 1
    }
    if (index + 3 < length) {
      output[writeOffset] = ((thirdSextet & 3) << 6) | fourthSextet
      writeOffset += 1
    }
  }
  return output.subarray(0, writeOffset)
}

export function encodeBase64Bytes(bytes: Uint8Array): string {
  let output = ''
  for (let index = 0; index < bytes.length; index += 3) {
    const firstByte = (bytes[index] ?? 0) & 0xff
    const hasSecond = index + 1 < bytes.length
    const hasThird = index + 2 < bytes.length
    const secondByte = hasSecond ? (bytes[index + 1] ?? 0) & 0xff : 0
    const thirdByte = hasThird ? (bytes[index + 2] ?? 0) & 0xff : 0
    const triple = (firstByte << 16) | (secondByte << 8) | thirdByte
    output += base64Alphabet.charAt((triple >> 18) & 63)
    output += base64Alphabet.charAt((triple >> 12) & 63)
    output += hasSecond ? base64Alphabet.charAt((triple >> 6) & 63) : '='
    output += hasThird ? base64Alphabet.charAt(triple & 63) : '='
  }
  return output
}
