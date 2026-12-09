import { defineConfig } from 'tsdown'

export default defineConfig({
  entry: {
    prelude: 'src/index.ts',
  },
  format: ['iife'],
  platform: 'browser',
  globalName: '__unimusic_prelude',
  dts: false,
  deps: {
    alwaysBundle: [/.*/],
    onlyBundle: false,
  },
  inputOptions: {
    resolve: {
      conditionNames: ['browser', 'import', 'require', 'default'],
      mainFields: ['browser', 'module', 'main'],
    },
  },
  outputOptions: {
    entryFileNames: '[name].js',
  },
})
