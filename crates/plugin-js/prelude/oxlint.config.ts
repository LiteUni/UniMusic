import oxlint from '@mzwing/oxc-config'

const baseConfig = oxlint({
  type: 'lib',
  node: false,
  typescript: {
    erasableOnly: true,
  },
  antislop: true,
  unicorn: {
    overrides: {
      // QuickJS prelude bundles the `buffer` npm polyfill rather than Node's built-in `node:buffer`
      'unicorn/prefer-node-protocol': 'off',
      // oxfmt formats hex literals in lowercase
      'unicorn/number-literal-case': 'off',
    },
  },
})

export default {
  ...baseConfig,
  overrides: [
    ...(baseConfig.overrides ?? []),
    {
      // Ambient global declarations require `var` to augment typeof globalThis
      files: ['**/*.d.ts'],
      rules: {
        'no-var': 'off',
        'vars-on-top': 'off',
      },
    },
  ],
}
