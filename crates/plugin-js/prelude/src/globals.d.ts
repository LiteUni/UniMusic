declare module 'core-js-pure/actual/url/index.js' {
  const urlPolyfill: typeof URL
  export default urlPolyfill
}

declare module 'core-js-pure/actual/url-search-params/index.js' {
  const urlSearchParamsPolyfill: typeof URLSearchParams
  export default urlSearchParamsPolyfill
}

declare var __unimusic: import('./types.ts').UnimusicHostBridge
declare var __unimusic_compile:
  | ((id: number, source: string, userVariables: Record<string, string>) => string)
  | undefined
declare var __unimusic_call: ((id: number, method: string, args: unknown[]) => Promise<string>) | undefined
declare var __unimusic_set_variables: ((id: number, userVariables: Record<string, string>) => void) | undefined
declare var __unimusic_unload: ((id: number) => void) | undefined
declare var Buffer: typeof import('buffer').Buffer | undefined
declare var lx: unknown
