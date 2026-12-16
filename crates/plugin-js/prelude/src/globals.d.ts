declare module 'core-js-pure/actual/url/index.js' {
  const urlPolyfill: typeof URL
  export default urlPolyfill
}

declare module 'core-js-pure/actual/url-search-params/index.js' {
  const urlSearchParamsPolyfill: typeof URLSearchParams
  export default urlSearchParamsPolyfill
}

declare var __unimusic: import('./types.ts').UnimusicHostBridge
declare var __unimusic_compile: ((id: number, source: string, userVariablesJson: string) => string) | undefined
declare var __unimusic_call: ((id: number, method: string, argsJson: string) => Promise<string>) | undefined
declare var __unimusic_set_variables: ((id: number, userVariablesJson: string) => void) | undefined
declare var __unimusic_unload: ((id: number) => void) | undefined
declare var Buffer: typeof import('buffer').Buffer | undefined
declare var lx: unknown
