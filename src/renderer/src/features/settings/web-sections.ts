import { isHosted } from '@renderer/lib/platform'
import type { SectionDef } from './model'

/**
 * What the web client's Settings leave out, by section and row: only what a browser cannot do.
 * Only the hosted client signs in to a Kettu account.
 */
const LEFT_OUT: Partial<Record<SectionDef['id'], readonly string[] | 'all'>> = {
  // Kettu's cloud is switched on the computer itself.
  account: [
    ...(isHosted
      ? []
      : ['account', 'plan', 'devices', 'storage', 'points', 'subscription', 'account-footer']),
    'cloud',
    'other-connections',
  ],
}

/**
 * The list's groups without what the web client leaves out; a section left without rows goes,
 * and so does a group left empty.
 */
export function webClusters(clusters: SectionDef[][]): SectionDef[][] {
  return clusters
    .map((cluster) =>
      cluster.flatMap((section) => {
        const rows = LEFT_OUT[section.id]
        if (!rows) return [section]
        if (rows === 'all') return []
        const kept = section.rows.filter((row) => !rows.includes(row.id))
        return kept.length > 0 ? [{ ...section, rows: kept }] : []
      }),
    )
    .filter((cluster) => cluster.length > 0)
}
