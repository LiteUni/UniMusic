import * as bufferNamespace from 'buffer'
import bigInt from 'big-integer'
import * as cheerioNamespace from 'cheerio'
import cryptoJs from 'crypto-js'
import dayjs from 'dayjs'
import * as heNamespace from 'he'
import * as pakoNamespace from 'pako'
import qs from 'qs'
import { createPluginAxios } from '../http/axios-adapter.ts'

export type PluginRequire = (moduleName: string) => unknown

const webdavStub = {
  createClient(): never {
    throw new Error('webdav is not supported in UniMusic')
  },
}

function withDefaultExport(namespaceObject: Record<string, unknown>): Record<string, unknown> {
  const cloned: Record<string, unknown> = { ...namespaceObject }
  cloned.default = cloned
  return cloned
}

const sharedModules: Record<string, unknown> = {
  buffer: withDefaultExport(bufferNamespace),
  cheerio: withDefaultExport(cheerioNamespace),
  'crypto-js': cryptoJs,
  dayjs,
  'big-integer': bigInt,
  pako: withDefaultExport(pakoNamespace),
  qs,
  he: withDefaultExport(heNamespace),
  webdav: webdavStub,
}

export function createPluginRequire(): PluginRequire {
  const modules: Record<string, unknown> = { ...sharedModules, axios: createPluginAxios() }
  return function pluginRequire(moduleName: string): unknown {
    if (!Object.hasOwn(modules, moduleName)) {
      throw new Error(`Cannot find module '${moduleName}'`)
    }
    const moduleValue = modules[moduleName]
    if (
      moduleValue !== null &&
      (typeof moduleValue === 'object' || typeof moduleValue === 'function') &&
      !('default' in moduleValue) &&
      Object.isExtensible(moduleValue)
    ) {
      ;(moduleValue as Record<string, unknown>).default = moduleValue
    }
    return moduleValue
  }
}
