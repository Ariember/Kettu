import js from '@eslint/js'
import eslintConfigPrettier from 'eslint-config-prettier/flat'
import reactHooks from 'eslint-plugin-react-hooks'
import reactRefresh from 'eslint-plugin-react-refresh'
import { defineConfig, globalIgnores } from 'eslint/config'
import globals from 'globals'
import tseslint from 'typescript-eslint'
import kettu from './tools/lint/eslint-plugin.mjs'

const SDK_MESSAGE = 'Load the SDK with loadClaudeSdk from src/agent-host/claude/sdk.ts.'
const DESKTOP_MESSAGE = 'Keep the desktop native. The host services run under Node.js.'
const RESTRICTED_PATHS = [
  { name: '@anthropic-ai/claude-agent-sdk', message: SDK_MESSAGE },
  { name: 'electron', message: DESKTOP_MESSAGE },
]
const RESTRICTED_PATTERNS = [
  { group: ['@anthropic-ai/claude-agent-sdk/*'], message: SDK_MESSAGE },
  {
    group: ['electron/*', '@electron/*', '@electron-toolkit/*', 'electron-*'],
    message: DESKTOP_MESSAGE,
  },
]
const TRANS_MESSAGE =
  "Import Trans from '@renderer/components/trans' instead of 'react-i18next' so TypeScript and tsgo do not expand every locale namespace."

export default defineConfig([
  globalIgnores([
    'out',
    'dist',
    '.worktrees',
    'src/renderer/src/lib/cn-tables.ts',
    // affectUI's own files, kept as the registry ships them.
    'src/renderer/src/components/affect',
  ]),
  {
    files: ['**/*.{ts,tsx,mts,mjs}'],
    extends: [js.configs.recommended, tseslint.configs.recommended],
  },
  {
    files: [
      'vitest.config.mts',
      'vite.daemon.config.mts',
      'vite.web.config.mts',
      'vite.viewers.config.mts',
      'src/host-services/**/*.ts',
      'src/agent-host/**/*.ts',
      'src/device-host/**/*.ts',
      'native/desktop/preview/**/*.{ts,mts,mjs}',
      'src/terminal-host/**/*.ts',
      'src/plugin-host/**/*.ts',
      'src/remote-host/**/*.ts',
      'src/daemon/**/*.ts',
      'tools/**/*.{ts,mjs}',
    ],
    languageOptions: { globals: globals.node },
  },
  {
    // The Claude Agent SDK's license grants no right to ship it, so Kettu installs it on first use
    // and loads it from there with its own types; an import would bundle it or need it installed.
    files: ['**/*.{ts,tsx,mts,mjs}'],
    rules: {
      'no-restricted-imports': [
        'error',
        { paths: RESTRICTED_PATHS, patterns: RESTRICTED_PATTERNS },
      ],
    },
  },
  {
    files: ['src/renderer/**/*.{ts,tsx}'],
    extends: [reactHooks.configs.flat.recommended, reactRefresh.configs.vite],
    languageOptions: { globals: globals.browser },
  },
  {
    // react-i18next's TransLegacy generic order causes multi-gigabyte type expansion during cold
    // renderer checks and breaks tsgo namespace inference; route every call site through our thin
    // typed wrapper instead.
    files: ['src/renderer/**/*.{ts,tsx}'],
    ignores: ['src/renderer/src/components/trans.tsx'],
    rules: {
      'no-restricted-imports': [
        'error',
        {
          paths: [
            ...RESTRICTED_PATHS,
            { name: 'react-i18next', importNames: ['Trans'], message: TRANS_MESSAGE },
          ],
          patterns: RESTRICTED_PATTERNS,
        },
      ],
    },
  },
  {
    // Colors live in src/renderer/src/styles/tokens.css; tools/lint/css-colors.mjs covers the CSS.
    // Unstable store selectors (returning fresh objects/arrays without useShallow) trigger React #185.
    files: ['src/renderer/**/*.{ts,tsx}'],
    ignores: ['**/*.test.ts', '**/*.test.tsx'],
    plugins: { kettu },
    rules: {
      'kettu/no-color-literals': 'error',
      'kettu/no-unstable-store-selector': 'error',
    },
  },
  {
    // shadcn/ui components export their variant helpers next to the component.
    files: ['src/renderer/src/components/ui/**/*.tsx'],
    rules: { 'react-refresh/only-export-components': 'off' },
  },
  eslintConfigPrettier,
])
