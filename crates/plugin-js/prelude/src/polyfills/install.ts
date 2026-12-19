import type { ConsoleShim } from '../types.ts'
import { Buffer } from 'buffer'
import UrlSearchParamsPolyfill from 'core-js-pure/actual/url-search-params/index.js'
import UrlPolyfill from 'core-js-pure/actual/url/index.js'
import { hostBridge } from '../runtime/primordials.ts'
import { decodeBase64Bytes, encodeLatin1Base64 } from './base64.ts'
import { installEncodingPolyfills } from './encoding.ts'

function atobPolyfill(input: string): string {
  const bytes = decodeBase64Bytes(input)
  const chunks: string[] = []
  const chunkSize = 2048
  for (let offset = 0; offset < bytes.length; offset += chunkSize) {
    const slice = bytes.subarray(offset, offset + chunkSize)
    chunks.push(String.fromCharCode(...slice))
  }
  return chunks.join('')
}

function getRandomValuesPolyfill<T extends ArrayBufferView>(typedArray: T): T {
  const view = new Uint8Array(typedArray.buffer, typedArray.byteOffset, typedArray.byteLength)
  for (let index = 0; index < view.length; index += 1) {
    view[index] = Math.floor(Math.random() * 256)
  }
  return typedArray
}

function installCryptoPolyfill(): void {
  if (typeof globalThis.crypto !== 'object' || globalThis.crypto === null) {
    Reflect.set(globalThis, 'crypto', { getRandomValues: getRandomValuesPolyfill })
    return
  }
  if (typeof globalThis.crypto.getRandomValues !== 'function') {
    globalThis.crypto.getRandomValues = getRandomValuesPolyfill
  }
}

function toTimerNumber(value: unknown): number {
  const numeric = Number(value)
  return Number.isNaN(numeric) ? 0 : numeric
}

function scheduleTimer(
  callback: (...args: unknown[]) => void,
  delayMs: number | undefined,
  repeat: boolean,
  args: unknown[],
): number {
  return hostBridge.setTimeout(
    () => {
      callback(...args)
    },
    toTimerNumber(delayMs ?? 0),
    repeat,
  )
}

function installTimerPolyfills(): void {
  if (typeof globalThis.setTimeout === 'function') {
    return
  }
  Reflect.set(globalThis, 'setTimeout', (callback: (...args: unknown[]) => void, delayMs = 0, ...args: unknown[]) =>
    scheduleTimer(callback, delayMs, false, args),
  )
  globalThis.clearTimeout = (timerId?: number) => {
    hostBridge.clearTimer(toTimerNumber(timerId))
  }
  Reflect.set(globalThis, 'setInterval', (callback: (...args: unknown[]) => void, delayMs = 0, ...args: unknown[]) =>
    scheduleTimer(callback, delayMs, true, args),
  )
  globalThis.clearInterval = (timerId?: number) => {
    hostBridge.clearTimer(toTimerNumber(timerId))
  }
}

function installGlobals(): void {
  if (typeof globalThis.URL !== 'function') {
    globalThis.URL = UrlPolyfill
  }
  if (typeof globalThis.URLSearchParams !== 'function') {
    globalThis.URLSearchParams = UrlSearchParamsPolyfill
  }
  if (typeof globalThis.Buffer !== 'function') {
    globalThis.Buffer = Buffer
  }
  if (typeof globalThis.atob !== 'function') {
    globalThis.atob = atobPolyfill
  }
  if (typeof globalThis.btoa !== 'function') {
    globalThis.btoa = encodeLatin1Base64
  }
  installEncodingPolyfills()
  installCryptoPolyfill()
  installTimerPolyfills()
}

function noop(): void {}

export function createConsoleShim(): ConsoleShim {
  return {
    log: noop,
    info: noop,
    warn: noop,
    error: noop,
    debug: noop,
  }
}

installGlobals()
