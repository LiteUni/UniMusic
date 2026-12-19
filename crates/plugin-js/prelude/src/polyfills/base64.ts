const base64Alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'
const base64StripPattern = /[\s=]/gu
const base64Lookup = new Uint8Array(256)
base64Lookup.fill(255)
const base64CharCodes = new Uint8Array(64)
const encodeChunkBytes = 1536
const encodeChunkChars = 2048
const equalsCharCode = 61
for (let index = 0; index < base64Alphabet.length; index += 1) {
  const code = base64Alphabet.charCodeAt(index)
  base64Lookup[code] = index
  base64CharCodes[index] = code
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

function appendBase64Block(bytes: Uint8Array, length: number, codeChunk: Uint8Array, chunks: string[]): void {
  let chunkPos = 0
  for (let index = 0; index < length; index += 3) {
    const firstByte = (bytes[index] ?? 0) & 0xff
    const hasSecond = index + 1 < length
    const hasThird = index + 2 < length
    const secondByte = hasSecond ? (bytes[index + 1] ?? 0) & 0xff : 0
    const thirdByte = hasThird ? (bytes[index + 2] ?? 0) & 0xff : 0
    const triple = (firstByte << 16) | (secondByte << 8) | thirdByte
    codeChunk[chunkPos] = base64CharCodes[(triple >> 18) & 63] ?? 0
    codeChunk[chunkPos + 1] = base64CharCodes[(triple >> 12) & 63] ?? 0
    codeChunk[chunkPos + 2] = hasSecond ? (base64CharCodes[(triple >> 6) & 63] ?? 0) : equalsCharCode
    codeChunk[chunkPos + 3] = hasThird ? (base64CharCodes[triple & 63] ?? 0) : equalsCharCode
    chunkPos += 4
    if (chunkPos === encodeChunkChars) {
      chunks.push(String.fromCharCode(...codeChunk))
      chunkPos = 0
    }
  }
  if (chunkPos > 0) {
    chunks.push(String.fromCharCode(...codeChunk.subarray(0, chunkPos)))
  }
}

export function encodeBase64Bytes(bytes: Uint8Array): string {
  if (bytes.length === 0) {
    return ''
  }
  const codeChunk = new Uint8Array(encodeChunkChars)
  const chunks: string[] = []
  appendBase64Block(bytes, bytes.length, codeChunk, chunks)
  return chunks.join('')
}

export function encodeLatin1Base64(input: string): string {
  if (input.length === 0) {
    return ''
  }
  const byteChunk = new Uint8Array(encodeChunkBytes)
  const codeChunk = new Uint8Array(encodeChunkChars)
  const chunks: string[] = []
  for (let offset = 0; offset < input.length; offset += encodeChunkBytes) {
    const blockLen = Math.min(encodeChunkBytes, input.length - offset)
    for (let index = 0; index < blockLen; index += 1) {
      byteChunk[index] = input.charCodeAt(offset + index) & 0xff
    }
    appendBase64Block(byteChunk, blockLen, codeChunk, chunks)
  }
  return chunks.join('')
}
