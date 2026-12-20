import * as bufferNamespace from 'buffer'
import bigInt from 'big-integer'
import * as cheerioNamespace from 'cheerio'
import cryptoJs from 'crypto-js'
import dayjs from 'dayjs'
import * as heNamespace from 'he'
import * as pakoNamespace from 'pako'
import qs from 'qs'
import { createPluginAxios } from '../http/axios-adapter.ts'
import { isRecord } from '../types.ts'
import { objectCreate, objectEntries, objectFreeze, objectHasOwn } from './primordials.ts'

export type PluginRequire = (moduleName: string) => unknown

type DayjsLocalePreset = Parameters<typeof dayjs.locale>[0]
type DayjsLocaleObject = Parameters<typeof dayjs.locale>[1]

interface QsFormats {
  default: 'RFC1738' | 'RFC3986'
  formatters: Record<string, ((value: string) => string) | undefined>
  RFC1738: string
  RFC3986: string
  WHATWG: string
}

const webdavStub = objectFreeze({
  createClient(): never {
    throw new Error('webdav is not supported in UniMusic')
  },
})

function withDefaultExport(namespaceObject: Record<string, unknown>): Record<string, unknown> {
  const cloned: Record<string, unknown> = { ...namespaceObject }
  cloned.default = cloned
  return cloned
}

function attachDefaultOnce<T extends object>(target: T): T {
  if (!objectHasOwn(target, 'default') && Object.isExtensible(target)) {
    ;(target as Record<string, unknown>).default = target
  }
  return target
}

function createPluginBigInt(): typeof bigInt {
  const wrapper = ((...args: Parameters<typeof bigInt>) =>
    (bigInt as (...callArgs: Parameters<typeof bigInt>) => ReturnType<typeof bigInt>)(...args)) as typeof bigInt
  Reflect.setPrototypeOf(wrapper, bigInt)
  return attachDefaultOnce(wrapper)
}

function createPluginDayjs(): typeof dayjs {
  let currentLocale = 'en'
  const pluginLocales = objectCreate(null) as Record<string, DayjsLocaleObject>
  pluginLocales.en = dayjs.Ls.en

  function resolveKnownLocale(preset: string): string | undefined {
    const lower = preset.toLowerCase()
    if (objectHasOwn(pluginLocales, lower)) {
      return lower
    }
    const dashIndex = lower.indexOf('-')
    if (dashIndex > 0) {
      const base = lower.slice(0, dashIndex)
      if (objectHasOwn(pluginLocales, base)) {
        return base
      }
    }
    return undefined
  }

  function registerLocale(preset: string | DayjsLocalePreset, object?: DayjsLocaleObject, isLocal?: boolean): string {
    // Register locally in Day.js so the shared global locale stays 'en'
    const registered = dayjs.locale(preset, object, true)
    if (typeof registered !== 'string' || registered === '') {
      return currentLocale
    }
    pluginLocales[registered] = object ?? (preset as DayjsLocaleObject)
    if (!isLocal) {
      currentLocale = registered
    }
    return registered
  }

  const pluginDayjs = ((...args: unknown[]): dayjs.Dayjs => {
    if (dayjs.isDayjs(args[0])) {
      return dayjs(args[0])
    }
    if (args.length <= 1) {
      return dayjs(args[0] as dayjs.ConfigType, { locale: currentLocale } as dayjs.OptionType)
    }
    if (isRecord(args[1])) {
      const config = args[1].locale === undefined ? { ...args[1], locale: currentLocale } : args[1]
      return (dayjs as (...callArgs: unknown[]) => dayjs.Dayjs)(args[0], config, ...args.slice(2))
    }
    const instance =
      args.length === 2
        ? (dayjs as (...callArgs: unknown[]) => dayjs.Dayjs)(args[0], args[1], currentLocale)
        : (dayjs as (...callArgs: unknown[]) => dayjs.Dayjs)(...args)
    return typeof args[2] !== 'string' && instance.locale() !== currentLocale
      ? instance.locale(currentLocale)
      : instance
  }) as typeof dayjs

  Reflect.setPrototypeOf(pluginDayjs, dayjs)
  Reflect.set(pluginDayjs, 'Ls', pluginLocales)

  pluginDayjs.unix = (timestamp: number): dayjs.Dayjs => pluginDayjs(timestamp * 1000)

  Reflect.set(pluginDayjs, 'extend', <T = unknown>(plugin: dayjs.PluginFunc<T>, option?: T) => {
    dayjs.extend(plugin, option)
    return pluginDayjs
  })

  pluginDayjs.locale = (preset?: DayjsLocalePreset, object?: DayjsLocaleObject, isLocal?: boolean): string => {
    if (preset === undefined || preset === null || preset === '') {
      return currentLocale
    }
    if (typeof preset !== 'string') {
      return registerLocale(preset, object, isLocal)
    }
    const lower = preset.toLowerCase()
    if (object) {
      return registerLocale(lower, object, isLocal)
    }
    const resolved = resolveKnownLocale(lower)
    if (resolved !== undefined) {
      if (!isLocal) {
        currentLocale = resolved
      }
      return resolved
    }
    return isLocal ? '' : currentLocale
  }

  return attachDefaultOnce(pluginDayjs)
}

function mergeHeOptions<T extends object>(options: T | undefined, defaults: T): T {
  if (!options) {
    return { ...defaults }
  }
  const merged = { ...defaults } as Record<string, unknown>
  const overrides = options as Record<string, unknown>
  for (const [key] of objectEntries(defaults)) {
    if (objectHasOwn(overrides, key)) {
      merged[key] = overrides[key]
    }
  }
  return merged as T
}

function createPluginHe(): Record<string, unknown> {
  const encode: typeof heNamespace.encode = (text, options) =>
    heNamespace.encode(text, mergeHeOptions(options, encode.options))
  encode.options = { ...heNamespace.encode.options }

  const decode: typeof heNamespace.decode = (html, options) =>
    heNamespace.decode(html, mergeHeOptions(options, decode.options))
  decode.options = { ...heNamespace.decode.options }

  return withDefaultExport({
    ...heNamespace,
    encode,
    decode,
    unescape: decode,
  })
}

function createPluginQs(): Record<string, unknown> {
  const rawFormats = Reflect.get(qs, 'formats') as QsFormats
  const formats: QsFormats = {
    ...rawFormats,
    formatters: { ...rawFormats.formatters },
  }
  return withDefaultExport({
    ...qs,
    formats,
    stringify(object: unknown, options?: qs.IStringifyOptions<qs.BooleanOptional>): string {
      if (options?.format !== undefined) {
        return qs.stringify(object, options)
      }
      const selectedFormat = formats.default
      const formatter = objectHasOwn(formats.formatters, selectedFormat)
        ? formats.formatters[selectedFormat]
        : undefined
      return formatter !== undefined
        ? qs.stringify(object, { ...options, format: selectedFormat })
        : qs.stringify(object, options)
    },
  })
}

const moduleFactories = objectCreate(null) as Record<string, () => unknown>
moduleFactories.buffer = () => withDefaultExport(bufferNamespace)
moduleFactories.cheerio = () => withDefaultExport(cheerioNamespace)
moduleFactories['crypto-js'] = () => withDefaultExport(cryptoJs)
moduleFactories.dayjs = createPluginDayjs
moduleFactories['big-integer'] = createPluginBigInt
moduleFactories.pako = () => withDefaultExport(pakoNamespace)
moduleFactories.qs = createPluginQs
moduleFactories.he = createPluginHe
moduleFactories.webdav = () => webdavStub
moduleFactories.axios = () => attachDefaultOnce(createPluginAxios())

export function createPluginRequire(): PluginRequire {
  const cache = objectCreate(null) as Record<string, unknown>

  return function pluginRequire(moduleName: string): unknown {
    if (typeof moduleName !== 'string' || !objectHasOwn(moduleFactories, moduleName)) {
      throw new Error(`Cannot find module '${String(moduleName)}'`)
    }
    if (objectHasOwn(cache, moduleName)) {
      return cache[moduleName]
    }
    const factory = moduleFactories[moduleName]
    if (factory === undefined) {
      throw new Error(`Cannot find module '${String(moduleName)}'`)
    }
    const loaded = factory()
    cache[moduleName] = loaded
    return loaded
  }
}
