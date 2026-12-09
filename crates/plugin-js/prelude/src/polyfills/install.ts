import type { ConsoleShim } from '../types.ts'
import { Buffer } from 'buffer'
import UrlSearchParamsPolyfill from 'core-js-pure/actual/url-search-params/index.js'
import UrlPolyfill from 'core-js-pure/actual/url/index.js'
import { decodeBase64Bytes, encodeBase64Bytes } from './base64.ts'
import { installEncodingPolyfills } from './encoding.ts'

function atobPolyfill(input: string): string {
  const bytes = decodeBase64Bytes(input)
  let output = ''
  for (const byte of bytes) {
    output += String.fromCodePoint(byte)
  }
  return output
}

function btoaPolyfill(input: string): string {
  const bytes = new Uint8Array(input.length)
  for (let index = 0; index < input.length; index += 1) {
    bytes[index] = (input.codePointAt(index) ?? 0) & 0xff
  }
  return encodeBase64Bytes(bytes)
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
  return globalThis.__unimusic.setTimeout(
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
    globalThis.__unimusic.clearTimer(toTimerNumber(timerId))
  }
  Reflect.set(globalThis, 'setInterval', (callback: (...args: unknown[]) => void, delayMs = 0, ...args: unknown[]) =>
    scheduleTimer(callback, delayMs, true, args),
  )
  globalThis.clearInterval = (timerId?: number) => {
    globalThis.__unimusic.clearTimer(toTimerNumber(timerId))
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
    globalThis.btoa = btoaPolyfill
  }
  installEncodingPolyfills()
  installCryptoPolyfill()
  installTimerPolyfills()
}

function formatLogArg(value: unknown): string {
  if (typeof value === 'string') {
    return value
  }
  try {
    return JSON.stringify(value) ?? ''
  } catch {
    return String(value)
  }
}

function forwardConsoleLog(level: string): (...args: unknown[]) => void {
  return (...args: unknown[]) => {
    globalThis.__unimusic.log(level, args.map(formatLogArg).join(' '))
  }
}

export function createConsoleShim(): ConsoleShim {
  return {
    log: forwardConsoleLog('info'),
    info: forwardConsoleLog('info'),
    warn: forwardConsoleLog('warn'),
    error: forwardConsoleLog('error'),
    debug: forwardConsoleLog('debug'),
  }
}

installGlobals()
