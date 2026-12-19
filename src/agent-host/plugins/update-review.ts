import { createHash } from 'node:crypto'
import type { InstalledKettuPlugin } from '@shared/plugins'

// Both sides of the local host bridge compute this from the installed snapshot.
// The previous package's private directory, values and credentials are excluded.
type ReviewedPlugin = Pick<
  InstalledKettuPlugin,
  | 'id'
  | 'revision'
  | 'updatedAt'
  | 'installedAt'
  | 'contents'
  | 'previous'
  | 'held'
  | 'availableUpdate'
>

export function pluginUpdateReview(plugin: ReviewedPlugin): string {
  const { held, availableUpdate, previous } = plugin
  return createHash('sha256')
    .update(
      JSON.stringify([
        plugin.id,
        plugin.installedAt,
        plugin.updatedAt,
        plugin.revision,
        plugin.contents.version,
        previous && [previous.revision, previous.version],
        held && [
          held.revision,
          held.version,
          held.foundAt,
          held.script,
          held.permissions,
          held.declared,
          held.servers?.map((s) => [s.name, s.type, s.runs, s.change, s.digest]),
          held.native,
          held.nativeDigest,
        ],
        availableUpdate && [
          availableUpdate.revision,
          availableUpdate.version,
          availableUpdate.foundAt,
        ],
      ]),
    )
    .digest('hex')
}
