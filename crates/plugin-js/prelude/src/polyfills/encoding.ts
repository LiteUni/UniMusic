function toUint8Array(input: AllowSharedBufferSource): Uint8Array {
  if (input instanceof Uint8Array) {
    return input
  }
  if (ArrayBuffer.isView(input)) {
    return new Uint8Array(input.buffer, input.byteOffset, input.byteLength)
  }
  return new Uint8Array(input)
}

function bytesToHex(bytes: Uint8Array): string {
  let hex = ''
  for (const byte of bytes) {
    hex += (byte & 0xff).toString(16).padStart(2, '0')
  }
  return hex
}

function decodeUtf8Bytes(bytes: Uint8Array): string {
  let output = ''
  let index = 0
  while (index < bytes.length) {
    const firstByte = bytes[index] ?? 0
    index += 1
    if (firstByte < 0x80) {
      output += String.fromCodePoint(firstByte)
    } else if ((firstByte & 0xe0) === 0xc0 && index < bytes.length) {
      const secondByte = bytes[index] ?? 0
      output += String.fromCodePoint(((firstByte & 0x1f) << 6) | (secondByte & 0x3f))
      index += 1
    } else if ((firstByte & 0xf0) === 0xe0 && index + 1 < bytes.length) {
      const secondByte = bytes[index] ?? 0
      const thirdByte = bytes[index + 1] ?? 0
      output += String.fromCodePoint(((firstByte & 0x0f) << 12) | ((secondByte & 0x3f) << 6) | (thirdByte & 0x3f))
      index += 2
    } else if ((firstByte & 0xf8) === 0xf0 && index + 2 < bytes.length) {
      const secondByte = bytes[index] ?? 0
      const thirdByte = bytes[index + 1] ?? 0
      const fourthByte = bytes[index + 2] ?? 0
      const codePoint =
        ((firstByte & 0x07) << 18) | ((secondByte & 0x3f) << 12) | ((thirdByte & 0x3f) << 6) | (fourthByte & 0x3f)
      index += 3
      output += codePoint <= 0x10_ff_ff ? String.fromCodePoint(codePoint) : '\uFFFD'
    } else {
      output += '\uFFFD'
    }
  }
  return output
}

function encodeUtf8String(input = ''): Uint8Array<ArrayBuffer> {
  const bytes: number[] = []
  for (let index = 0; index < input.length; index += 1) {
    const codePoint = input.codePointAt(index) ?? 0
    if (codePoint < 0x80) {
      bytes.push(codePoint)
    } else if (codePoint < 0x08_00) {
      bytes.push(0xc0 | (codePoint >> 6), 0x80 | (codePoint & 0x3f))
    } else if (codePoint > 0xff_ff) {
      index += 1
      bytes.push(
        0xf0 | (codePoint >> 18),
        0x80 | ((codePoint >> 12) & 0x3f),
        0x80 | ((codePoint >> 6) & 0x3f),
        0x80 | (codePoint & 0x3f),
      )
    } else {
      bytes.push(0xe0 | (codePoint >> 12), 0x80 | ((codePoint >> 6) & 0x3f), 0x80 | (codePoint & 0x3f))
    }
  }
  return new Uint8Array(bytes)
}

class TextEncoderPolyfill implements TextEncoder {
  readonly encoding = 'utf-8'

  encode(input = ''): Uint8Array<ArrayBuffer> {
    return encodeUtf8String(input)
  }

  encodeInto(source: string, destination: Uint8Array): TextEncoderEncodeIntoResult {
    let read = 0
    let written = 0
    while (read < source.length) {
      const codePoint = source.codePointAt(read) ?? 0
      const utf16Units = codePoint > 0xff_ff ? 2 : 1
      const utf8Bytes = encodeUtf8String(source.slice(read, read + utf16Units))
      if (written + utf8Bytes.length > destination.length) {
        break
      }
      destination.set(utf8Bytes, written)
      read += utf16Units
      written += utf8Bytes.length
    }
    return { read, written }
  }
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
    const bytes = toUint8Array(input)
    if (bytes.length === 0) {
      return ''
    }
    if (this.encoding !== 'utf-8') {
      return globalThis.__unimusic.textDecode(bytesToHex(bytes), this.encoding)
    }
    return decodeUtf8Bytes(bytes)
  }
}

export function installEncodingPolyfills(): void {
  if (typeof globalThis.TextEncoder !== 'function') {
    globalThis.TextEncoder = TextEncoderPolyfill
  }
  globalThis.TextDecoder = TextDecoderPolyfill
}
