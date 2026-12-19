import * as bufferNamespace from 'buffer'
import bigInt from 'big-integer'
import * as cheerioNamespace from 'cheerio'
import cryptoJs from 'crypto-js'
import dayjs from 'dayjs'
import * as heNamespace from 'he'
import * as pakoNamespace from 'pako'
import qs from 'qs'
import { createPluginAxios } from '../http/axios-adapter.ts'
import { objectCreate, objectFreeze, objectHasOwn } from './primordials.ts'

export type PluginRequire = (moduleName: string) => unknown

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
  if (!('default' in target) && Object.isExtensible(target)) {
    ;(target as Record<string, unknown>).default = target
  }
  return target
}

const dayjsExport = attachDefaultOnce(dayjs)
const bigIntExport = attachDefaultOnce(bigInt)

const moduleFactories = objectCreate(null) as Record<string, () => unknown>
moduleFactories.buffer = () => withDefaultExport(bufferNamespace)
moduleFactories.cheerio = () => withDefaultExport(cheerioNamespace)
moduleFactories['crypto-js'] = () => withDefaultExport(cryptoJs)
moduleFactories.dayjs = () => dayjsExport
moduleFactories['big-integer'] = () => bigIntExport
moduleFactories.pako = () => withDefaultExport(pakoNamespace)
moduleFactories.qs = () => withDefaultExport(qs)
moduleFactories.he = () => withDefaultExport(heNamespace)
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
