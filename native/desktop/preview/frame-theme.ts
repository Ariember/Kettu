import type { ThemeToken } from '@shared/themes'

// The initial document and the native mode-change message must expose the same
// properties. In particular, the plugin runtime drops any keys absent on update.
export type FrameKind = 'artifact' | 'plugin' | 'genui'

const common: ThemeToken[] = [
  'bg-app',
  'bg-surface',
  'bg-subtle',
  'bg-code-block',
  'bg-hover',
  'bg-raised',
  'border-default',
  'border-subtle',
  'border-strong',
  'text-primary',
  'text-secondary',
  'text-tertiary',
  'primary-from',
  'primary-hover-from',
  'primary-foreground',
  'success',
  'success-tint',
  'warning',
  'warning-tint',
  'danger',
  'danger-tint',
]

const extra: Record<FrameKind, ThemeToken[]> = {
  artifact: ['bg-sidebar', 'bg-selected', 'control-on'],
  plugin: [
    'bg-sidebar',
    'bg-selected',
    'text-placeholder',
    'focus',
    'danger-border',
    'attention',
    'attention-dot',
  ],
  genui: ['focus', 'danger-border', 'attention', 'attention-dot', 'merged', 'agent-teal'],
}

export function frameTokens(
  kind: FrameKind,
  color: (key: ThemeToken) => string,
): Record<string, string> {
  const tokens = Object.fromEntries(
    [...common, ...extra[kind]].map((key) => ['--' + key, color(key)]),
  )
  if (kind === 'artifact') {
    return {
      ...tokens,
      '--font-sans':
        'Inter, system-ui, -apple-system, "Segoe UI", "Microsoft YaHei UI", sans-serif',
      '--font-mono': '"JetBrains Mono", ui-monospace, Consolas, monospace',
    }
  }
  if (kind === 'plugin') {
    return {
      ...tokens,
      '--series-1': '#2f6bff',
      '--series-2': '#8b5cf6',
      '--series-3': '#14b8a6',
      '--series-4': '#f59e0b',
      '--series-5': '#ec4899',
      '--series-6': '#64748b',
      '--font-sans': 'Inter, system-ui, -apple-system, sans-serif',
      '--font-mono': '"JetBrains Mono", ui-monospace, monospace',
      '--radius-sm': '6px',
      '--radius-md': '8px',
      '--radius-lg': '12px',
      '--ui-scale': '1',
    }
  }
  return tokens
}
