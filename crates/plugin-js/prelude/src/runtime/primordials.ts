import type { UnimusicHostBridge } from '../types.ts'
import UrlSearchParamsPolyfill from 'core-js-pure/actual/url-search-params/index.js'

const rawBridge = globalThis.__unimusic

export const hostBridge: UnimusicHostBridge = Object.freeze({
  fetch: rawBridge.fetch.bind(rawBridge),
  setTimeout: rawBridge.setTimeout.bind(rawBridge),
  clearTimer: rawBridge.clearTimer.bind(rawBridge),
  textDecode: rawBridge.textDecode.bind(rawBridge),
})

Reflect.deleteProperty(globalThis, '__unimusic')

const intrinsicFunction = Function
const reflectConstruct = Reflect.construct
const arrayBufferIsViewFn = ArrayBuffer.isView.bind(ArrayBuffer)

export interface IsolatedMap<K, V> {
  get: (key: K) => V | undefined
  set: (key: K, value: V) => void
  delete: (key: K) => boolean
}

export function createIsolatedMap<K, V>(): IsolatedMap<K, V> {
  const map = new Map<K, V>()
  const boundGet = map.get.bind(map)
  const boundSet = map.set.bind(map)
  const boundDelete = map.delete.bind(map)
  return Object.freeze({
    get: boundGet,
    set: boundSet,
    delete: boundDelete,
  })
}

export function createFunctionFromSource(body: string): unknown {
  return reflectConstruct(intrinsicFunction, [body])
}

export function isBufferView(value: unknown): value is ArrayBufferView {
  return arrayBufferIsViewFn(value)
}

export const jsonParse = JSON.parse
export const jsonStringify = JSON.stringify
export const objectHasOwn = Object.hasOwn
export const objectEntries = Object.entries
export const objectCreate = Object.create
export const objectDefineProperty = Object.defineProperty
export const objectGetOwnPropertyDescriptor = Object.getOwnPropertyDescriptor
export const objectFreeze = Object.freeze
export const arrayIsArray = Array.isArray
export const urlSearchParamsClass = UrlSearchParamsPolyfill
