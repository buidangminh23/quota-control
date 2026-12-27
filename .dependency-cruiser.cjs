module.exports = {
  forbidden: [
    {
      name: 'no-circular',
      severity: 'error',
      from: {},
      to: { circular: true },
    },
    {
      name: 'shared-layers-not-to-components',
      severity: 'error',
      from: { path: '^src/(model|state|lib|i18n)/' },
      to: { path: '^src/components/' },
    },
    {
      name: 'no-cross-feature-internals',
      severity: 'error',
      from: { path: '^src/components/([^/]+)/' },
      to: {
        path: '^src/components/[^/]+/',
        pathNot: [
          '^src/components/$1/',
          '^src/components/ui/',
          '^src/components/[^/]+/index\\.tsx?$',
        ],
      },
    },
  ],
  options: {
    doNotFollow: { path: 'node_modules' },
    exclude: {
      path: [
        '(^|/)node_modules/',
        '(^|/)(dist|src-tauri|crates|third_party|android-widget|generated|__generated__)/',
        '\\.(test|spec)\\.tsx?$',
        '(^|/)__tests__/',
        '^src/model/testHelpers\\.ts$',
        '\\.generated\\.tsx?$',
      ],
    },
    tsPreCompilationDeps: true,
    tsConfig: { fileName: 'tsconfig.json' },
    enhancedResolveOptions: {
      extensions: ['.ts', '.tsx', '.d.ts', '.js', '.json'],
    },
  },
}
