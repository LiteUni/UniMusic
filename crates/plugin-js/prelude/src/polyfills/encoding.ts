import { hostBridge } from '../runtime/primordials.ts'

const utf8HostDecodeThreshold = 4096

function toUint8Array(input: AllowSharedBufferSource): Uint8Array {
  if (input instanceof Uint8Array) {
    return input
  }
  if (ArrayBuffer.isView(input)) {
    return new Uint8Array(input.buffer, input.byteOffset, input.byteLength)
  }
  return new Uint8Array(input)
}

function flushCodeUnits(codeUnits: number[], chunks: string[]): void {
  if (codeUnits.length > 0) {
    chunks.push(String.fromCharCode(...codeUnits))
    codeUnits.length = 0
  }
}

function pushCodePoint(codeUnits: number[], codePoint: number): void {
  if (codePoint <= 0xff_ff) {
    codeUnits.push(codePoint)
  } else if (codePoint <= 0x10_ff_ff) {
    const shifted = codePoint - 0x1_00_00
    codeUnits.push((shifted >> 10) | 0xd8_00, (shifted & 0x3_ff) | 0xdc_00)
  } else {
    codeUnits.push(0xff_fd)
  }
}

function decodeUtf8Bytes(bytes: Uint8Array): string {
  const codeUnits: number[] = []
  const chunks: string[] = []
  let index = 0
  while (index < bytes.length) {
    const firstByte = bytes[index] ?? 0
    index += 1
    if (firstByte < 0x80) {
      codeUnits.push(firstByte)
    } else if ((firstByte & 0xe0) === 0xc0 && index < bytes.length) {
      const secondByte = bytes[index] ?? 0
      codeUnits.push(((firstByte & 0x1f) << 6) | (secondByte & 0x3f))
      index += 1
    } else if ((firstByte & 0xf0) === 0xe0 && index + 1 < bytes.length) {
      const secondByte = bytes[index] ?? 0
      const thirdByte = bytes[index + 1] ?? 0
      codeUnits.push(((firstByte & 0x0f) << 12) | ((secondByte & 0x3f) << 6) | (thirdByte & 0x3f))
      index += 2
    } else if ((firstByte & 0xf8) === 0xf0 && index + 2 < bytes.length) {
      const secondByte = bytes[index] ?? 0
      const thirdByte = bytes[index + 1] ?? 0
      const fourthByte = bytes[index + 2] ?? 0
      const codePoint =
        ((firstByte & 0x07) << 18) | ((secondByte & 0x3f) << 12) | ((thirdByte & 0x3f) << 6) | (fourthByte & 0x3f)
      index += 3
      pushCodePoint(codeUnits, codePoint)
    } else {
      codeUnits.push(0xff_fd)
    }
    if (codeUnits.length >= 2048) {
      flushCodeUnits(codeUnits, chunks)
    }
  }
  flushCodeUnits(codeUnits, chunks)
  return chunks.join('')
}

function utf8CodePointByteLength(codePoint: number): number {
  if (codePoint < 0x80) {
    return 1
  }
  if (codePoint < 0x08_00) {
    return 2
  }
  return codePoint > 0xff_ff ? 4 : 3
}

function measureUtf8Length(input: string): number {
  let byteLength = 0
  for (let index = 0; index < input.length; index += 1) {
    const codePoint = input.codePointAt(index) ?? 0
    if (codePoint > 0xff_ff) {
      index += 1
    }
    byteLength += utf8CodePointByteLength(codePoint)
  }
  return byteLength
}

function writeUtf8Into(source: string, destination: Uint8Array): TextEncoderEncodeIntoResult {
  let read = 0
  let written = 0
  while (read < source.length) {
    const codePoint = source.codePointAt(read) ?? 0
    const utf16Units = codePoint > 0xff_ff ? 2 : 1
    const byteCount = utf8CodePointByteLength(codePoint)
    if (written + byteCount > destination.length) {
      break
    }
    if (byteCount === 1) {
      destination[written] = codePoint
    } else if (byteCount === 2) {
      destination[written] = 0xc0 | (codePoint >> 6)
      destination[written + 1] = 0x80 | (codePoint & 0x3f)
    } else if (byteCount === 3) {
      destination[written] = 0xe0 | (codePoint >> 12)
      destination[written + 1] = 0x80 | ((codePoint >> 6) & 0x3f)
      destination[written + 2] = 0x80 | (codePoint & 0x3f)
    } else {
      destination[written] = 0xf0 | (codePoint >> 18)
      destination[written + 1] = 0x80 | ((codePoint >> 12) & 0x3f)
      destination[written + 2] = 0x80 | ((codePoint >> 6) & 0x3f)
      destination[written + 3] = 0x80 | (codePoint & 0x3f)
    }
    read += utf16Units
    written += byteCount
  }
  return { read, written }
}

class TextEncoderPolyfill implements TextEncoder {
  readonly encoding = 'utf-8'

  encode(input = ''): Uint8Array<ArrayBuffer> {
    if (input === '') {
      return new Uint8Array(0)
    }
    const output = new Uint8Array(measureUtf8Length(input))
    writeUtf8Into(input, output)
    return output
  }

  encodeInto(source: string, destination: Uint8Array): TextEncoderEncodeIntoResult {
    return writeUtf8Into(source, destination)
  }
}

export function decodeUtf8Source(input: AllowSharedBufferSource): string {
  const bytes = toUint8Array(input)
  if (bytes.length === 0) {
    return ''
  }
  if (bytes.length >= utf8HostDecodeThreshold) {
    return hostBridge.textDecode(bytes, 'utf-8')
  }
  return decodeUtf8Bytes(bytes)
}

class TextDecoderPolyfill implements TextDecoder {
  readonly encoding: string
  readonly fatal: boolean
  readonly ignoreBOM: boolean

  constructor(label = 'utf-8', options?: TextDecoderOptions) {
    const clean = label.trim().toLowerCase()
    this.encoding = clean === '' || clean === 'utf-8' || clean === 'utf8' ? 'utf-8' : clean
    this.fatal = options?.fatal ?? false
    this.ignoreBOM = options?.ignoreBOM ?? false
  }

  decode(input?: AllowSharedBufferSource, _options?: TextDecodeOptions): string {
    if (input === undefined) {
      return ''
    }
    if (this.encoding === 'utf-8') {
      return decodeUtf8Source(input)
    }
    const bytes = toUint8Array(input)
    return bytes.length === 0 ? '' : hostBridge.textDecode(bytes, this.encoding)
  }
}

export function installEncodingPolyfills(): void {
  if (typeof globalThis.TextEncoder !== 'function') {
    globalThis.TextEncoder = TextEncoderPolyfill
  }
  globalThis.TextDecoder = TextDecoderPolyfill
}
