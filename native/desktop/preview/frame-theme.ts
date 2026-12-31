import type { ThemeToken } from '@shared/themes'

// The initial document and the native mode-change message must expose the same properties.
export type FrameKind = 'artifact' | 'genui'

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
  return tokens
}
