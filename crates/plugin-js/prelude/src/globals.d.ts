declare module 'core-js-pure/actual/url/index.js' {
  const urlPolyfill: typeof URL
  export default urlPolyfill
}

declare module 'core-js-pure/actual/url-search-params/index.js' {
  const urlSearchParamsPolyfill: typeof URLSearchParams
  export default urlSearchParamsPolyfill
}

declare var __unimusic: import('./types.ts').UnimusicHostBridge
declare var __unimusic_compile: ((source: string) => string) | undefined
declare var __unimusic_call: ((method: string, argsJson: string) => Promise<string>) | undefined
declare var __unimusic_plugin: import('./types.ts').PluginDefinition | undefined
declare var __unimusic_quality_cfg: import('./types.ts').QualityRuntimeConfig | undefined
declare var __unimusic_user_vars: Record<string, string> | undefined
declare var Buffer: typeof import('buffer').Buffer | undefined
declare var lx: unknown
