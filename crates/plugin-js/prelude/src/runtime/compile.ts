import type { ConsoleShim, PluginDefinition, PluginMethodHandler, QualityRuntimeConfig } from '../types.ts'
import type { PluginRequire } from './modules.ts'
import { createConsoleShim } from '../polyfills/install.ts'
import { isRecord, isUnknownArray } from '../types.ts'
import { createPluginRequire } from './modules.ts'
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

const hostCapabilities: PluginCapabilities = Object.freeze({
  lyric: Object.freeze({ structured: false }),
})

const defaultProQualities = ['128k', '320k', 'flac', 'flac24bit']

function normalizeMediaItem(item: Record<string, unknown>, platform: string): Record<string, unknown> {
  const output: Record<string, unknown> = { ...item, platform }
  delete output.$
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
  return items.filter(hasValidId).map(item => normalizeMediaItem(item, platform))
}

interface PluginUserState {
  userVariables: Record<string, string>
}

interface LoadedPlugin {
  definition: PluginDefinition
  qualityConfig: QualityRuntimeConfig
  state: PluginUserState
}

const loadedPlugins = new Map<number, LoadedPlugin>()

function parseUserVariables(userVariablesJson: string): Record<string, string> {
  const parsed: unknown = JSON.parse(userVariablesJson)
  if (!isRecord(parsed)) {
    return {}
  }
  const variables: Record<string, string> = {}
  for (const [key, value] of Object.entries(parsed)) {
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
    appVersion: '0.1.2',
    os: 'macos',
    lang: 'zh-CN',
  }
  return Object.defineProperty(env, 'capabilities', {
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
    return {
      isEnd: response.isEnd !== false,
      data: normalizeMediaItems(response.data, platform),
    }
  },
  getPlaylistInfo(rawResult, platform) {
    if (!isRecord(rawResult)) {
      return null
    }
    return {
      isEnd: rawResult.isEnd !== false,
      playlistItem: normalizeOptionalItem(rawResult.playlistItem ?? rawResult.sheetItem, platform),
      musicList: normalizeMediaItems(rawResult.musicList, platform),
    }
  },
  getTopLists(rawResult, platform) {
    if (!isUnknownArray(rawResult)) {
      return []
    }
    const output: Record<string, unknown>[] = []
    for (const group of rawResult) {
      if (isRecord(group)) {
        output.push({
          ...group,
          data: normalizeMediaItems(group.data, platform),
        })
      }
    }
    return output
  },
  getTopListDetail(rawResult, platform) {
    const response = isRecord(rawResult) ? rawResult : {}
    const list = isUnknownArray(response.musicList) ? response.musicList : response.data
    return {
      isEnd: response.isEnd !== false,
      topListItem: normalizeOptionalItem(response.topListItem, platform),
      musicList: normalizeMediaItems(list, platform),
    }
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
  if (Object.hasOwn(resultNormalizers, method)) {
    const normalizer = resultNormalizers[method]
    if (normalizer !== undefined) {
      return normalizer(rawResult, platform)
    }
  }
  return rawResult ?? null
}

function evaluatePluginModule(source: string, state: PluginUserState): unknown {
  const env = createPluginEnv(state)
  const moduleObject: { exports: unknown } = { exports: {} }
  const processObject = {
    platform: env.os,
    version: env.appVersion,
    env,
  }
  // oxlint-disable-next-line no-new-func, typescript/no-implied-eval
  const buildFactory = new Function(
    `return function(require,__musicfree_require,module,exports,console,env,URL,process){\nreturn (function(){\n${source}\n})();\n}`,
  ) as () => PluginFactory
  const factory = buildFactory()
  const pluginRequire = createPluginRequire()
  const previousLxDescriptor = Object.getOwnPropertyDescriptor(globalThis, 'lx')
  Object.defineProperty(globalThis, 'lx', {
    configurable: true,
    get(): never {
      throw new Error('检测到洛雪音乐（LX Music）音源脚本；UniMusic 仅支持 MusicFree JS 插件与 WASM 插件')
    },
  })
  try {
    factory(
      pluginRequire,
      pluginRequire,
      moduleObject,
      moduleObject.exports,
      createConsoleShim(),
      env,
      globalThis.URL,
      processObject,
    )
  } finally {
    if (previousLxDescriptor !== undefined) {
      Object.defineProperty(globalThis, 'lx', previousLxDescriptor)
    } else {
      delete (globalThis as { lx?: unknown }).lx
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

export function compilePlugin(id: number, source: string, userVariablesJson: string): string {
  const state: PluginUserState = {
    userVariables: parseUserVariables(userVariablesJson),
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
  const { supportedSearchType, userVariables } = pluginDefinition
  const meta: PluginMetaOutput = {
    platform: pluginDefinition.platform,
    supportedSearchType: isUnknownArray(supportedSearchType) ? supportedSearchType : null,
    supportedQualities,
    userVariables: isUnknownArray(userVariables) ? userVariables : [],
    supportedMethods,
    version: readOptionalString(pluginDefinition.version),
    author: readOptionalString(pluginDefinition.author),
    srcUrl: readOptionalString(pluginDefinition.srcUrl),
    appVersion: readOptionalString(pluginDefinition.appVersion),
    defaultSearchType: readOptionalString(pluginDefinition.defaultSearchType),
  }
  return JSON.stringify(meta)
}

export function setPluginVariables(id: number, userVariablesJson: string): void {
  getLoadedPlugin(id).state.userVariables = parseUserVariables(userVariablesJson)
}

export function unloadPlugin(id: number): void {
  loadedPlugins.delete(id)
}

export async function callPlugin(id: number, method: string, argsJson: string): Promise<string> {
  const { definition: pluginDefinition, qualityConfig } = getLoadedPlugin(id)
  const parsed: unknown = JSON.parse(argsJson !== '' ? argsJson : '[]')
  const args = isUnknownArray(parsed) ? parsed : []
  const handler = resolveMethod(pluginDefinition, method)
  if (handler === undefined) {
    return JSON.stringify(method === 'search' ? { isEnd: true, data: [] } : null)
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
    return JSON.stringify(media ?? null)
  }
  const rawResult = await handler.apply(pluginDefinition, args)
  return JSON.stringify(normalizeCallResult(method, rawResult, pluginDefinition.platform))
}
