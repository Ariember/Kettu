// The oldest Oinas a listing's version installs on, as its own manifest says: a theme's
// `minKettuVersion` in `theme.json`, or a workflow's `limits.parallel` in `workflow.yaml`. The
// install refuses an older one by itself; this only lets the listing's page say so before.

import gt from 'semver/functions/gt'
import valid from 'semver/functions/valid'
import type { PublishKind } from '@shared/market-publish'
import { workflowYamlMinKettuVersion } from '@shared/workflow-parallel'

/** Far more than any manifest; a larger one is left to the install to judge. */
export const NEEDS_FILE_BYTES = 256 * 1024

/** The file of a version that says which Oinas it needs; null for a kind that never says. */
export function needsFile(kind: PublishKind): string | null {
  if (kind === 'theme') return 'theme.json'
  return kind === 'workflow' ? 'workflow.yaml' : null
}

const record = (value: unknown): Record<string, unknown> | null =>
  typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null

/** Returns `wanted` when it is a valid semver strictly newer than `current`; null otherwise. */
export function neededVersion(wanted: string | null | undefined, current: string): string | null {
  if (!wanted || !current || !valid(wanted) || !valid(current)) return null
  return gt(wanted, current) ? wanted : null
}

/** The Oinas version the manifest asks for when `current` is older; null when it will do or is not said. */
export function neededKettu(kind: PublishKind, manifest: string, current: string): string | null {
  try {
    if (kind === 'workflow') {
      return neededVersion(workflowYamlMinKettuVersion(manifest), current)
    }
    if (kind === 'theme') {
      const raw = record(JSON.parse(manifest))
      const wanted = raw?.minKettuVersion
      return typeof wanted === 'string' ? neededVersion(wanted, current) : null
    }
    return null
  } catch {
    return null
  }
}
