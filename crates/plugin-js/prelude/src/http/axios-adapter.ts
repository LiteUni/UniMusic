import type {
  AxiosInstance,
  AxiosRequestConfig,
  AxiosResponse,
  AxiosStatic,
  CreateAxiosDefaults,
  InternalAxiosRequestConfig,
  ResponseType,
} from 'axios'
import axios, { AxiosError, AxiosHeaders } from 'axios'
import qs from 'qs'
import { decodeBase64Bytes } from '../polyfills/base64.ts'
import { isRecord } from '../types.ts'

interface HostFetchRequest {
  method: string
  url: string
  headers: Record<string, string>
  body: string | null
  timeoutMs: number
}

interface HostFetchResponse {
  status: number
  statusText?: string
  headers?: Record<string, string>
  bodyBase64?: string
  error?: string
  code?: string
}

const defaultTimeoutMs = 10_000
const schemePattern = /^(?:[a-z][a-z\d+\-.]*:)?\/\//iu
const trailingSlashesPattern = /\/+$/u
const leadingSlashesPattern = /^\/+/u

function normalizeHeadersObject(headers: unknown): Record<string, string> {
  const output: Record<string, string> = {}
  if (!isRecord(headers)) {
    return output
  }
  const raw = typeof headers.toJSON === 'function' ? (headers.toJSON as () => unknown)() : headers
  if (!isRecord(raw)) {
    return output
  }
  for (const [key, value] of Object.entries(raw)) {
    if (value !== undefined && value !== null) {
      output[key] = Array.isArray(value) ? value.map(String).join(', ') : String(value)
    }
  }
  return output
}

async function hostFetch(payload: HostFetchRequest): Promise<HostFetchResponse> {
  const rawResponse = await globalThis.__unimusic.fetch(JSON.stringify(payload))
  return JSON.parse(rawResponse) as HostFetchResponse
}

function serializeQueryParams(
  params: Record<string, unknown>,
  paramsSerializer: InternalAxiosRequestConfig<unknown, Record<string, unknown>>['paramsSerializer'],
): string {
  if (typeof paramsSerializer === 'function') {
    return paramsSerializer(params)
  }
  if (paramsSerializer !== undefined && typeof paramsSerializer.serialize === 'function') {
    return paramsSerializer.serialize(params)
  }
  return qs.stringify(params, { arrayFormat: 'brackets' })
}

function buildRequestUrl(config: InternalAxiosRequestConfig<unknown, Record<string, unknown>>): string {
  let fullUrl = config.url ?? ''
  if (config.baseURL !== undefined && config.baseURL !== '' && !schemePattern.test(fullUrl)) {
    const base = config.baseURL.replace(trailingSlashesPattern, '')
    const relative = fullUrl.replace(leadingSlashesPattern, '')
    fullUrl = relative !== '' ? `${base}/${relative}` : base
  }
  if (config.params !== undefined && config.params !== null) {
    const serialized = serializeQueryParams(config.params, config.paramsSerializer)
    if (serialized !== '') {
      const hashIndex = fullUrl.indexOf('#')
      if (hashIndex !== -1) {
        fullUrl = fullUrl.slice(0, hashIndex)
      }
      fullUrl += (fullUrl.includes('?') ? '&' : '?') + serialized
    }
  }
  return fullUrl
}

function serializeRequestBody(data: unknown): string | null {
  if (data === undefined || data === null) {
    return null
  }
  if (typeof data === 'string') {
    return data
  }
  if (data instanceof URLSearchParams) {
    return data.toString()
  }
  if (ArrayBuffer.isView(data) || data instanceof ArrayBuffer) {
    return new TextDecoder().decode(data)
  }
  return JSON.stringify(data)
}

function parseResponseData(bodyBase64: string | undefined, responseType: ResponseType | undefined): unknown {
  const bytes = decodeBase64Bytes(bodyBase64 ?? '')
  if (responseType === 'arraybuffer') {
    return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength)
  }
  const text = new TextDecoder().decode(bytes)
  if (responseType === 'text') {
    return text
  }
  try {
    return JSON.parse(text)
  } catch {
    return text
  }
}

async function hostAxiosAdapter(rawConfig: InternalAxiosRequestConfig): Promise<AxiosResponse<unknown, unknown>> {
  const config = rawConfig as InternalAxiosRequestConfig<unknown, Record<string, unknown>>
  const url = buildRequestUrl(config)
  const method = (config.method ?? 'get').toUpperCase()
  const headers = normalizeHeadersObject(config.headers)
  const body = serializeRequestBody(config.data)
  const rawTimeout = Number(config.timeout)
  const timeoutMs = Number.isFinite(rawTimeout) && rawTimeout > 0 ? rawTimeout : defaultTimeoutMs
  const hostResponse = await hostFetch({
    method,
    url,
    headers,
    body,
    timeoutMs,
  })
  if (hostResponse.error !== undefined && hostResponse.error !== '') {
    const code = hostResponse.code !== undefined && hostResponse.code !== '' ? hostResponse.code : 'ERR_NETWORK'
    throw new AxiosError(hostResponse.error, code, config)
  }
  const response: AxiosResponse<unknown, unknown> = {
    data: parseResponseData(hostResponse.bodyBase64, config.responseType),
    status: hostResponse.status,
    statusText: hostResponse.statusText ?? '',
    headers: AxiosHeaders.from(hostResponse.headers ?? {}),
    config,
  }
  const validate = config.validateStatus
  const isValidStatus =
    typeof validate === 'function' ? validate(response.status) : response.status >= 200 && response.status < 300
  if (!isValidStatus) {
    throw new AxiosError(
      `Request failed with status code ${response.status}`,
      response.status >= 500 ? 'ERR_BAD_RESPONSE' : 'ERR_BAD_REQUEST',
      config,
      null,
      response,
    )
  }
  return response
}

function attachAxiosStatics(instance: AxiosInstance): AxiosStatic {
  return Object.assign(instance, {
    Axios: axios.Axios,
    AxiosError: axios.AxiosError,
    CanceledError: axios.CanceledError,
    Cancel: axios.Cancel,
    CancelToken: axios.CancelToken,
    isCancel: axios.isCancel,
    isAxiosError: axios.isAxiosError,
    all: axios.all,
    spread: axios.spread,
    toFormData: axios.toFormData,
    formToJSON: axios.formToJSON,
    getAdapter: axios.getAdapter,
    mergeConfig: axios.mergeConfig,
    AxiosHeaders: axios.AxiosHeaders,
    HttpStatusCode: axios.HttpStatusCode,
    VERSION: axios.VERSION,
  })
}

function wrapAxiosInstance(instance: AxiosInstance): AxiosStatic {
  const baseCreate = instance.create.bind(instance)
  instance.create = (config?: CreateAxiosDefaults): AxiosInstance => {
    const { headers: defaultHeaders, ...restDefaults } = instance.defaults
    const defaultsConfig: AxiosRequestConfig = {
      ...restDefaults,
      adapter: hostAxiosAdapter,
    }
    Reflect.set(defaultsConfig, 'headers', { ...defaultHeaders })
    const merged = axios.mergeConfig(defaultsConfig, (config ?? {}) as AxiosRequestConfig)
    return wrapAxiosInstance(baseCreate(merged as CreateAxiosDefaults))
  }
  return attachAxiosStatics(instance)
}

export function createPluginAxios(): AxiosStatic {
  return wrapAxiosInstance(axios.create({ timeout: defaultTimeoutMs, adapter: hostAxiosAdapter }))
}
