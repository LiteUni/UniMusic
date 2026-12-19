import type { PluginDefinition, PluginMethodHandler, QualityRuntimeConfig } from '../types.ts'
import { isRecord, isUnknownArray } from '../types.ts'

interface MediaSourceResult {
  url?: string
  [key: string]: unknown
}

export type LegacyQuality = 'low' | 'standard' | 'high' | 'super'

export interface InvokeMediaSourceOptions {
  pluginDefinition: PluginDefinition
  handler: PluginMethodHandler
  qualityConfig: QualityRuntimeConfig
  args: unknown[]
}

const qualityLadder = [
  '32k',
  '64k',
  '96k',
  '128k',
  '192k',
  '256k',
  '320k',
  'flac',
  'flac24bit',
  'hires',
  'vinyl',
  'dolby',
  'atmos',
  'atmos_plus',
  'master',
]

const legacyToPro: Record<string, string> = {
  low: '128k',
  standard: '320k',
  high: 'flac',
  super: 'flac24bit',
}

const defaultQuality = '320k'
const maxQualityCandidates = 3

function toProQuality(quality: string): string {
  return legacyToPro[quality] ?? quality
}

export function toLegacyQuality(quality: string): LegacyQuality {
  if (quality === 'low' || quality === 'standard' || quality === 'high' || quality === 'super') {
    return quality
  }
  if (quality === '32k' || quality === '64k' || quality === '96k' || quality === '128k') {
    return 'low'
  }
  if (quality === '192k' || quality === '256k' || quality === '320k') {
    return 'standard'
  }
  if (quality === 'flac') {
    return 'high'
  }
  return 'super'
}

function qualityRank(quality: string): number {
  const index = qualityLadder.indexOf(quality)
  return index === -1 ? qualityLadder.length : index
}

function readRawSupportedQualities(pluginDefinition: Record<string, unknown>): unknown[] {
  if (isUnknownArray(pluginDefinition.supportedQualities)) {
    return pluginDefinition.supportedQualities
  }
  if (isRecord(pluginDefinition.pluginInfo) && isUnknownArray(pluginDefinition.pluginInfo.quality)) {
    return pluginDefinition.pluginInfo.quality.map(entry => (isRecord(entry) ? entry.id : entry))
  }
  return []
}

export function extractSupportedQualities(pluginDefinition: Record<string, unknown>): string[] {
  const seen = new Set<string>()
  for (const entry of readRawSupportedQualities(pluginDefinition)) {
    if (typeof entry !== 'string') {
      continue
    }
    const trimmed = entry.trim()
    if (trimmed !== '') {
      seen.add(toProQuality(trimmed))
    }
  }
  return [...seen].toSorted((left, right) => qualityRank(left) - qualityRank(right))
}

function rankQualityCandidates(musicItem: unknown, rawQuality: string, supported: readonly string[]): string[] {
  const target = toProQuality(rawQuality)
  const rawIndex = qualityLadder.indexOf(target)
  const targetRank = rawIndex === -1 ? qualityLadder.indexOf(defaultQuality) : rawIndex
  const lowerOrEqual = supported.filter(tier => qualityRank(tier) <= targetRank).toReversed()
  const higher = supported.filter(tier => qualityRank(tier) > targetRank)
  const baseOrder = lowerOrEqual.length > 0 ? lowerOrEqual : higher

  let ordered = baseOrder
  if (isRecord(musicItem) && isRecord(musicItem.qualities)) {
    const trackKeys = Object.keys(musicItem.qualities)
    if (trackKeys.length > 0) {
      const trackSet = new Set(trackKeys.map(toProQuality))
      const preferred = baseOrder.filter(tier => trackSet.has(tier))
      const rest = baseOrder.filter(tier => !trackSet.has(tier))
      ordered = [...preferred, ...rest]
    }
  }
  return (ordered.length > 0 ? ordered : [target]).slice(0, maxQualityCandidates)
}

function hasResolvedMediaUrl(response: unknown): response is MediaSourceResult {
  return isRecord(response) && typeof response.url === 'string' && response.url.length > 0
}

function withResolvedQuality(response: MediaSourceResult, attemptedQuality: string): MediaSourceResult {
  const reported = typeof response.quality === 'string' ? response.quality.trim() : ''
  const quality = reported !== '' ? toProQuality(reported) : toProQuality(attemptedQuality)
  return { ...response, quality }
}

export async function invokeGetMediaSource({
  pluginDefinition,
  handler,
  qualityConfig,
  args,
}: InvokeMediaSourceOptions): Promise<unknown> {
  const [musicItem, rawQualityArg] = args
  const rawQuality = typeof rawQualityArg === 'string' && rawQualityArg !== '' ? rawQualityArg : defaultQuality
  if (qualityConfig.legacy) {
    const legacyQuality = toLegacyQuality(rawQuality)
    const response = await handler.call(pluginDefinition, musicItem, legacyQuality)
    return hasResolvedMediaUrl(response) ? withResolvedQuality(response, legacyQuality) : response
  }
  const candidates = rankQualityCandidates(musicItem, rawQuality, qualityConfig.supported)
  let firstError: unknown = null
  for (const candidate of candidates) {
    try {
      const response = await handler.call(pluginDefinition, musicItem, candidate)
      if (hasResolvedMediaUrl(response)) {
        return withResolvedQuality(response, candidate)
      }
    } catch (error) {
      if (firstError === null) {
        firstError = error
      }
    }
  }
  if (firstError !== null) {
    throw firstError
  }
  return null
}
