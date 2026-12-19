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
import { decodeUtf8Source } from '../polyfills/encoding.ts'
import {
  arrayIsArray,
  hostBridge,
  isBufferView,
  jsonParse,
  jsonStringify,
  objectCreate,
  objectEntries,
  urlSearchParamsClass,
} from '../runtime/primordials.ts'
import { isRecord } from '../types.ts'

const defaultTimeoutMs = 10_000
const maxUrlLength = 65_536
const maxHeaderCount = 128
const maxHeaderBytes = 65_536
const maxRequestBodyBytes = 16 * 1024 * 1024
const maxResponseBodyBytes = 32 * 1024 * 1024
const schemePattern = /^(?:[a-z][a-z\d+\-.]*:)?\/\//iu
const httpSchemePattern = /^https?:\/\//iu
const controlCharsPattern = /[\r\n\0]/u
const headerNamePattern = /^[!#$%&'*+\-.^`|~\w]+$/u
// Allow ASCII printable + obs-text + HTAB; reject CR, LF, NUL, and other C0/DEL controls
// oxlint-disable-next-line no-control-regex
const invalidHeaderValuePattern = /[\0-\x08\x0A-\x1F\x7F]/u
const trailingSlashesPattern = /\/+$/u
const leadingSlashesPattern = /^\/+/u

function assertValidRequestUrl(url: string, config: InternalAxiosRequestConfig): string {
  if (url === '' || url.length > maxUrlLength || controlCharsPattern.test(url) || !httpSchemePattern.test(url)) {
    throw new AxiosError(`Invalid or unsupported request URL: ${url}`, 'ERR_BAD_REQUEST', config)
  }
  return url
}

function formatHeaderValue(key: string, value: unknown, config: InternalAxiosRequestConfig): string {
  if (!headerNamePattern.test(key)) {
    throw new AxiosError(`Invalid HTTP header name: ${key}`, 'ERR_BAD_REQUEST', config)
  }
  const text = arrayIsArray(value) ? value.map(String).join(', ') : String(value)
  if (invalidHeaderValuePattern.test(text)) {
    throw new AxiosError(`Invalid HTTP header value for ${key}`, 'ERR_BAD_REQUEST', config)
  }
  return text
}

function normalizeHeadersObject(headers: unknown, config: InternalAxiosRequestConfig): Record<string, string> {
  const output = objectCreate(null) as Record<string, string>
  if (!isRecord(headers)) {
    return output
  }
  const raw = typeof headers.toJSON === 'function' ? (headers.toJSON as () => unknown)() : headers
  if (!isRecord(raw)) {
    return output
  }
  let count = 0
  let totalBytes = 0
  for (const [key, value] of objectEntries(raw)) {
    if (value === undefined || value === null) {
      continue
    }
    count += 1
    if (count > maxHeaderCount) {
      throw new AxiosError('Too many HTTP request headers', 'ERR_BAD_REQUEST', config)
    }
    const text = formatHeaderValue(key, value, config)
    totalBytes += key.length + text.length
    if (totalBytes > maxHeaderBytes) {
      throw new AxiosError('HTTP request headers exceed maximum size', 'ERR_BAD_REQUEST', config)
    }
    output[key] = text
  }
  return output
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
  return assertValidRequestUrl(fullUrl, config)
}

function serializeRequestBody(data: unknown, config: InternalAxiosRequestConfig): string | null {
  if (data === undefined || data === null) {
    return null
  }
  let encoded: string
  if (typeof data === 'string') {
    encoded = data
  } else if (data instanceof urlSearchParamsClass) {
    encoded = data.toString()
  } else if (isBufferView(data) || data instanceof ArrayBuffer) {
    encoded = decodeUtf8Source(data)
  } else {
    encoded = jsonStringify(data)
  }
  const effectiveMax =
    typeof config.maxBodyLength === 'number' && Number.isFinite(config.maxBodyLength) && config.maxBodyLength > 0
      ? Math.min(config.maxBodyLength, maxRequestBodyBytes)
      : maxRequestBodyBytes
  if (encoded.length > effectiveMax) {
    throw new AxiosError('Request body exceeds maximum size', 'ERR_BAD_REQUEST', config)
  }
  return encoded
}

function parseResponseData(
  bodyData: ArrayBuffer | string | undefined,
  responseType: ResponseType | undefined,
  config: InternalAxiosRequestConfig,
): unknown {
  if (bodyData === undefined) {
    return responseType === 'arraybuffer' ? new ArrayBuffer(0) : ''
  }
  const effectiveMax =
    typeof config.maxContentLength === 'number' &&
    Number.isFinite(config.maxContentLength) &&
    config.maxContentLength > 0
      ? Math.min(config.maxContentLength, maxResponseBodyBytes)
      : maxResponseBodyBytes
  if (bodyData instanceof ArrayBuffer) {
    if (bodyData.byteLength > effectiveMax) {
      throw new AxiosError('Response body exceeds maximum size', 'ERR_BAD_RESPONSE', config)
    }
    return bodyData
  }
  if (bodyData.length > effectiveMax) {
    throw new AxiosError('Response body exceeds maximum size', 'ERR_BAD_RESPONSE', config)
  }
  if (responseType === 'text') {
    return bodyData
  }
  try {
    return jsonParse(bodyData)
  } catch {
    return bodyData
  }
}

async function hostAxiosAdapter(rawConfig: InternalAxiosRequestConfig): Promise<AxiosResponse<unknown, unknown>> {
  const config = rawConfig as InternalAxiosRequestConfig<unknown, Record<string, unknown>>
  const url = buildRequestUrl(config)
  const method = (config.method ?? 'get').toUpperCase()
  const headers = normalizeHeadersObject(config.headers, config)
  const body = serializeRequestBody(config.data, config)
  const rawTimeout = Number(config.timeout)
  const timeoutMs = Number.isFinite(rawTimeout) && rawTimeout > 0 ? rawTimeout : defaultTimeoutMs
  const wantArrayBuffer = config.responseType === 'arraybuffer'
  const hostResponse = await hostBridge.fetch(method, url, headers, body, timeoutMs, wantArrayBuffer)
  if (hostResponse.error !== undefined && hostResponse.error !== '') {
    const code = hostResponse.code !== undefined && hostResponse.code !== '' ? hostResponse.code : 'ERR_NETWORK'
    throw new AxiosError(hostResponse.error, code, config)
  }
  const response: AxiosResponse<unknown, unknown> = {
    data: parseResponseData(hostResponse.bodyData, config.responseType, config),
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
