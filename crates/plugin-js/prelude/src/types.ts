export interface HostFetchResponse {
  status: number
  statusText?: string
  headers?: Record<string, string>
  bodyData?: ArrayBuffer | string
  error?: string
  code?: string
}

export interface UnimusicHostBridge {
  fetch: (
    method: string,
    url: string,
    headers: Record<string, string>,
    body: string | null,
    timeoutMs: number,
    wantArrayBuffer: boolean,
  ) => Promise<HostFetchResponse>
  setTimeout: (callback: () => void, delayMs: number, repeat: boolean) => number
  clearTimer: (timerId: number) => void
  textDecode: (input: Uint8Array | ArrayBuffer, label: string) => string
}

export interface QualityRuntimeConfig {
  legacy: boolean
  supported: string[]
}

export interface PluginDefinition {
  platform: string
  supportedSearchType?: unknown
  supportedQualities?: unknown
  pluginInfo?: unknown
  userVariables?: unknown
  version?: unknown
  author?: unknown
  srcUrl?: unknown
  appVersion?: unknown
  defaultSearchType?: unknown
  [key: string]: unknown
}

export interface ConsoleShim {
  log: (...args: unknown[]) => void
  info: (...args: unknown[]) => void
  warn: (...args: unknown[]) => void
  error: (...args: unknown[]) => void
  debug: (...args: unknown[]) => void
}

export type PluginMethodHandler = (this: PluginDefinition, ...args: unknown[]) => unknown

export function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

export function isUnknownArray(value: unknown): value is unknown[] {
  return Array.isArray(value)
}
