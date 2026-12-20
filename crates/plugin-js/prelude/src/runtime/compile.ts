import type { ConsoleShim, PluginDefinition, PluginMethodHandler, QualityRuntimeConfig } from '../types.ts'
import type { PluginRequire } from './modules.ts'
import { createConsoleShim } from '../polyfills/install.ts'
import { isRecord, isUnknownArray } from '../types.ts'
import { createPluginRequire } from './modules.ts'
import {
  arrayIsArray,
  createFunctionFromSource,
  createIsolatedMap,
  jsonStringify,
  objectCreate,
  objectDefineProperty,
  objectEntries,
  objectFreeze,
  objectGetOwnPropertyDescriptor,
  objectHasOwn,
} from './primordials.ts'
import { extractSupportedQualities, invokeGetMediaSource } from './quality.ts'

interface PluginCapabilities {
  readonly lyric: {
    readonly structured: boolean
  }
}

interface PluginEnv {
  getUserVariables: () => Record<string, string>
  readonly userVariables: Record<string, string>
  appVersion: string
  os: string
  lang: string
  readonly capabilities?: PluginCapabilities
}

interface PluginMetaOutput {
  platform: string
  supportedSearchType: unknown[] | null
  supportedQualities: string[]
  userVariables: unknown[]
  supportedMethods: string[]
  version: string | null
  author: string | null
  srcUrl: string | null
  appVersion: string | null
  defaultSearchType: string | null
}

type PluginFactory = (
  requireFn: PluginRequire,
  musicfreeRequire: PluginRequire,
  moduleObject: { exports: unknown },
  exportsObject: unknown,
  consoleShim: ConsoleShim,
  env: PluginEnv,
  urlConstructor: typeof URL,
  processObject: { platform: string; version: string; env: PluginEnv },
) => void

const methodNames = [
  'search',
  'getMediaSource',
  'getMusicInfo',
  'getLyric',
  'getAlbumInfo',
  'getArtistWorks',
  'getPlaylistInfo',
  'getTopLists',
  'getTopListDetail',
  'getRecommendPlaylistTags',
  'getRecommendPlaylistsByTag',
  'getMusicComments',
  'importMusicItem',
  'importPlaylist',
]

const deprecatedFallbacks: Record<string, string> = {
  getPlaylistInfo: 'getMusicSheetInfo',
  importPlaylist: 'importMusicSheet',
  getRecommendPlaylistTags: 'getRecommendSheetTags',
  getRecommendPlaylistsByTag: 'getRecommendSheetsByTag',
}

const hostCapabilities: PluginCapabilities = objectFreeze({
  lyric: objectFreeze({ structured: false }),
})

const defaultProQualities = ['128k', '320k', 'flac', 'flac24bit']
const hostUrlConstructor = globalThis.URL

function normalizeMediaItem(item: Record<string, unknown>, platform: string): Record<string, unknown> {
  const output = objectCreate(null) as Record<string, unknown>
  for (const [key, value] of objectEntries(item)) {
    if (key !== '$' && key !== '__proto__') {
      output[key] = value
    }
  }
  output.platform = platform
  if (typeof output.id === 'number' && Number.isFinite(output.id)) {
    output.id = String(output.id)
  }
  return output
}

function hasValidId(item: unknown): item is Record<string, unknown> {
  if (!isRecord(item)) {
    return false
  }
  return (
    (typeof item.id === 'string' && item.id.length > 0) || (typeof item.id === 'number' && Number.isFinite(item.id))
  )
}

function normalizeMediaItems(items: unknown, platform: string): Record<string, unknown>[] {
  if (!isUnknownArray(items)) {
    return []
  }
  const normalized: Record<string, unknown>[] = []
  for (const item of items) {
    if (hasValidId(item)) {
      normalized.push(normalizeMediaItem(item, platform))
    }
  }
  return normalized
}

interface PluginUserState {
  userVariables: Record<string, string>
}

interface LoadedPlugin {
  definition: PluginDefinition
  qualityConfig: QualityRuntimeConfig
  state: PluginUserState
}

const loadedPlugins = createIsolatedMap<number, LoadedPlugin>()

function normalizeUserVariables(rawVars: unknown): Record<string, string> {
  const variables = objectCreate(null) as Record<string, string>
  if (!isRecord(rawVars)) {
    return variables
  }
  for (const [key, value] of objectEntries(rawVars)) {
    if (typeof value === 'string') {
      variables[key] = value
    }
  }
  return variables
}

function getLoadedPlugin(id: number): LoadedPlugin {
  const loaded = loadedPlugins.get(id)
  if (loaded === undefined) {
    throw new Error('Plugin not loaded')
  }
  return loaded
}

function createPluginEnv(state: PluginUserState): PluginEnv {
  const env: PluginEnv = {
    getUserVariables: () => ({ ...state.userVariables }),
    get userVariables(): Record<string, string> {
      return { ...state.userVariables }
    },
    appVersion: '0.3.0',
    os: 'macos',
    lang: 'zh-CN',
  }
  return objectDefineProperty(env, 'capabilities', {
    get: () => hostCapabilities,
    set() {},
    enumerable: true,
    configurable: false,
  })
}

function resolveMethod(pluginDefinition: PluginDefinition, method: string): PluginMethodHandler | undefined {
  const direct = pluginDefinition[method]
  if (typeof direct === 'function') {
    return direct as PluginMethodHandler
  }
  const legacyName = deprecatedFallbacks[method]
  if (legacyName === undefined) {
    return undefined
  }
  const legacy = pluginDefinition[legacyName]
  return typeof legacy === 'function' ? (legacy as PluginMethodHandler) : undefined
}

function normalizeOptionalItem(item: unknown, platform: string): Record<string, unknown> | null {
  return isRecord(item) ? normalizeMediaItem(item, platform) : null
}

const resultNormalizers: Record<string, (rawResult: unknown, platform: string) => unknown> = {
  search(rawResult, platform) {
    const response = isRecord(rawResult) ? rawResult : {}
    const output = objectCreate(null) as Record<string, unknown>
    output.isEnd = response.isEnd !== false
    output.data = normalizeMediaItems(response.data, platform)
    return output
  },
  getPlaylistInfo(rawResult, platform) {
    if (!isRecord(rawResult)) {
      return null
    }
    const output = objectCreate(null) as Record<string, unknown>
    output.isEnd = rawResult.isEnd !== false
    output.playlistItem = normalizeOptionalItem(rawResult.playlistItem ?? rawResult.sheetItem, platform)
    output.musicList = normalizeMediaItems(rawResult.musicList, platform)
    return output
  },
  getTopLists(rawResult, platform) {
    if (!isUnknownArray(rawResult)) {
      return []
    }
    const output: Record<string, unknown>[] = []
    for (const group of rawResult) {
      if (isRecord(group)) {
        const entry = objectCreate(null) as Record<string, unknown>
        for (const [key, value] of objectEntries(group)) {
          if (key !== '__proto__') {
            entry[key] = value
          }
        }
        entry.data = normalizeMediaItems(group.data, platform)
        output.push(entry)
      }
    }
    return output
  },
  getTopListDetail(rawResult, platform) {
    const response = isRecord(rawResult) ? rawResult : {}
    const list = isUnknownArray(response.musicList) ? response.musicList : response.data
    const output = objectCreate(null) as Record<string, unknown>
    output.isEnd = response.isEnd !== false
    output.topListItem = normalizeOptionalItem(response.topListItem, platform)
    output.musicList = normalizeMediaItems(list, platform)
    return output
  },
  importMusicItem: (rawResult, platform) => (hasValidId(rawResult) ? normalizeMediaItem(rawResult, platform) : null),
  importPlaylist(rawResult, platform) {
    let items: unknown = null
    if (isUnknownArray(rawResult)) {
      items = rawResult
    } else if (isRecord(rawResult)) {
      items = rawResult.musicList ?? rawResult.data ?? null
    }
    return items !== null ? normalizeMediaItems(items, platform) : null
  },
}

function normalizeCallResult(method: string, rawResult: unknown, platform: string): unknown {
  if (objectHasOwn(resultNormalizers, method)) {
    const normalizer = resultNormalizers[method]
    if (normalizer !== undefined) {
      return normalizer(rawResult, platform)
    }
  }
  return rawResult ?? null
}

function evaluatePluginModule(source: string, state: PluginUserState): unknown {
  // Parse source standalone first so unbalanced delimiters cannot escape the CommonJS IIFE wrapper
  createFunctionFromSource(source)

  const env = createPluginEnv(state)
  const moduleObject: { exports: unknown } = { exports: {} }
  const processObject = {
    platform: env.os,
    version: env.appVersion,
    env,
  }
  const buildFactory = createFunctionFromSource(
    `return function(require,__musicfree_require,module,exports,console,env,URL,process){\nreturn (function(){\n${source}\n})();\n}`,
  ) as () => PluginFactory
  const factory = buildFactory()
  const pluginRequire = createPluginRequire()
  const previousLxDescriptor = objectGetOwnPropertyDescriptor(globalThis, 'lx')
  const canInstallLxTrap = previousLxDescriptor === undefined || previousLxDescriptor.configurable === true
  if (canInstallLxTrap) {
    objectDefineProperty(globalThis, 'lx', {
      configurable: true,
      get(): never {
        throw new Error('检测到洛雪音乐（LX Music）音源脚本；UniMusic 仅支持 MusicFree JS 插件与 WASM 插件')
      },
    })
  }
  try {
    factory(
      pluginRequire,
      pluginRequire,
      moduleObject,
      moduleObject.exports,
      createConsoleShim(),
      env,
      hostUrlConstructor,
      processObject,
    )
  } finally {
    if (canInstallLxTrap) {
      const currentLx = objectGetOwnPropertyDescriptor(globalThis, 'lx')
      if (currentLx === undefined || currentLx.configurable === true) {
        if (previousLxDescriptor !== undefined) {
          objectDefineProperty(globalThis, 'lx', previousLxDescriptor)
        } else {
          Reflect.deleteProperty(globalThis, 'lx')
        }
      }
    }
  }
  const exported = moduleObject.exports
  return isRecord(exported) ? (exported.default ?? exported) : exported
}

function readOptionalString(value: unknown): string | null {
  return typeof value === 'string' ? value : null
}

function isPluginDefinition(value: unknown): value is PluginDefinition {
  return isRecord(value) && typeof value.platform === 'string' && value.platform !== ''
}

export function compilePlugin(id: number, source: string, userVariables: Record<string, string>): string {
  const state: PluginUserState = {
    userVariables: normalizeUserVariables(userVariables),
  }
  const pluginDefinition = evaluatePluginModule(source, state)
  if (!isPluginDefinition(pluginDefinition)) {
    throw new Error('Plugin missing valid platform string')
  }
  const supportedMethods = methodNames.filter(name => resolveMethod(pluginDefinition, name) !== undefined)
  let supportedQualities = extractSupportedQualities(pluginDefinition)
  let isLegacyQuality = false
  if (supportedQualities.length === 0 && supportedMethods.includes('getMediaSource')) {
    isLegacyQuality = true
    supportedQualities = [...defaultProQualities]
  }
  loadedPlugins.set(id, {
    definition: pluginDefinition,
    qualityConfig: {
      legacy: isLegacyQuality,
      supported: supportedQualities,
    },
    state,
  })
  const { supportedSearchType, userVariables: declaredVars } = pluginDefinition
  const meta = objectCreate(null) as PluginMetaOutput
  meta.platform = pluginDefinition.platform
  meta.supportedSearchType = isUnknownArray(supportedSearchType) ? supportedSearchType : null
  meta.supportedQualities = supportedQualities
  meta.userVariables = isUnknownArray(declaredVars) ? declaredVars : []
  meta.supportedMethods = supportedMethods
  meta.version = readOptionalString(pluginDefinition.version)
  meta.author = readOptionalString(pluginDefinition.author)
  meta.srcUrl = readOptionalString(pluginDefinition.srcUrl)
  meta.appVersion = readOptionalString(pluginDefinition.appVersion)
  meta.defaultSearchType = readOptionalString(pluginDefinition.defaultSearchType)
  return jsonStringify(meta)
}

export function setPluginVariables(id: number, userVariables: Record<string, string>): void {
  getLoadedPlugin(id).state.userVariables = normalizeUserVariables(userVariables)
}

export function unloadPlugin(id: number): void {
  loadedPlugins.delete(id)
}

export async function callPlugin(id: number, method: string, rawArgs: unknown[]): Promise<string> {
  const { definition: pluginDefinition, qualityConfig } = getLoadedPlugin(id)
  const args = arrayIsArray(rawArgs) ? [...rawArgs] : []
  const handler = resolveMethod(pluginDefinition, method)
  if (handler === undefined) {
    if (method === 'search') {
      const empty = objectCreate(null) as Record<string, unknown>
      empty.isEnd = true
      empty.data = []
      return jsonStringify(empty)
    }
    return 'null'
  }
  if (
    method === 'search' &&
    args[2] === 'playlist' &&
    isUnknownArray(pluginDefinition.supportedSearchType) &&
    pluginDefinition.supportedSearchType.includes('sheet')
  ) {
    args[2] = 'sheet'
  }
  if (method === 'getMediaSource') {
    const media = await invokeGetMediaSource({
      pluginDefinition,
      handler,
      qualityConfig,
      args,
    })
    return jsonStringify(media ?? null)
  }
  const rawResult = await handler.apply(pluginDefinition, args)
  return jsonStringify(normalizeCallResult(method, rawResult, pluginDefinition.platform))
}
