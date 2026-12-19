// Export immutable validated bytes, never a destination path. The save
// dialog and writes stay in GPUI. Publishing requires a separate review.
import { randomUUID } from 'node:crypto'
import type { ThemePackageFile } from '@shared/theme-package'
import { BUILTIN_THEME_ID, themeField, themeSlug } from '@shared/themes'
import type { ThemePackageExportMetadata } from '@shared/theme-tweaks'
import { zipThemePackageFiles, type ThemeStore } from '../../../src/host-services/themes'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'
import { ThemePublication, type PublishSource } from './live-theme-publication'

export type ThemePackageContext = Pick<ServiceContext, 'cloud' | 'port'>
export const packageActions = [
  'themePackagePrepare',
  'themePackagePage',
  'themePackageReview',
  'themePackagePublish',
  'themePackageRelease',
]

const PAGE_BYTES = 2 * 1024 * 1024
type Exported = PublishSource & {
  ticket: string
  payload: Buffer
}

function invalidUnless(condition: unknown): asserts condition {
  if (!condition) throw new PreviewError('invalid_request')
}
function metadata(input: unknown): ThemePackageExportMetadata {
  invalidUnless(input && typeof input === 'object' && !Array.isArray(input))
  const raw = input as Record<string, unknown>
  for (const [key, value] of Object.entries(raw)) {
    invalidUnless(['name', 'author', 'version', 'license', 'description'].includes(key))
    invalidUnless(typeof value === 'string' && value.length <= 280)
  }
  const name = themeField('name', raw.name)
  invalidUnless(name && themeSlug(name) !== BUILTIN_THEME_ID)
  const result: ThemePackageExportMetadata = { name }
  for (const key of ['author', 'version', 'license', 'description'] as const) {
    const value = (raw[key] as string | undefined)?.trim()
    if (!value) continue
    if (key === 'version' || key === 'author') invalidUnless(themeField(key, value))
    if (key === 'license') invalidUnless(value.length <= 64)
    result[key] = value
  }
  return result
}

function inventory(files: ThemePackageFile[]) {
  return files.map((file) => ({ path: file.path, size: file.data.byteLength }))
}

export class ThemePackages {
  private exported?: Exported
  private publication = new ThemePublication()

  clear() {
    this.exported = undefined
    this.publication.clear()
  }

  async run(
    store: ThemeStore,
    data: Record<string, unknown>,
    id: string,
    host?: ThemePackageContext,
  ): Promise<unknown> {
    const fields = (...keys: string[]) => {
      if (Object.keys(data).some((k) => !['action', 'generation', 'id', ...keys].includes(k)))
        throw new PreviewError('unexpected_field')
    }
    switch (data.action) {
      case 'themePackagePrepare': {
        fields('format', 'metadata', 'confirmed')
        invalidUnless(data.confirmed === true)
        invalidUnless(data.format === 'folder' || data.format === 'zip')
        this.clear()
        const built = await store.buildMergedPackage(id, metadata(data.metadata))
        if (!built.ok) return { issue: built.error.code }
        const { theme, files } = built.pkg
        const slug = themeSlug(theme.name) || 'theme'
        const zip = await zipThemePackageFiles(files)
        const payload = data.format === 'zip' ? zip : Buffer.concat(files.map((f) => f.data))
        const ticket = randomUUID()
        const entries = inventory(files)
        this.exported = { ticket, id, slug, zip, files: entries, payload }
        return {
          bundle: {
            ticket,
            id,
            slug,
            name: theme.name,
            version: theme.version,
            format: data.format,
            files: entries,
            bytes: payload.byteLength,
          },
        }
      }
      case 'themePackagePage': {
        fields('ticket', 'offset')
        const current = this.exported
        if (!current || data.ticket !== current.ticket || id !== current.id)
          throw new PreviewError('conflict')
        const { offset } = data
        invalidUnless(
          typeof offset === 'number' &&
            Number.isSafeInteger(offset) &&
            offset >= 0 &&
            offset < current.payload.byteLength &&
            offset % PAGE_BYTES === 0,
        )
        const bytes = current.payload.subarray(offset, offset + PAGE_BYTES)
        return { page: { ticket: current.ticket, offset, bytes: bytes.toString('base64') } }
      }
      case 'themePackageRelease': {
        fields('ticket')
        const saved = this.exported?.id === id && this.exported.ticket === data.ticket
        if (!saved && !this.publication.matches(id, data.ticket)) throw new PreviewError('conflict')
        this.clear()
        return { released: true }
      }
      case 'themePackageReview': {
        fields('ticket', 'confirmed')
        invalidUnless(data.confirmed === true)
        this.publication.clear()
        if (!host?.cloud?.()) return { issue: 'cloud-off' }
        let source: PublishSource
        if (data.ticket !== undefined) {
          if (!this.exported || this.exported.ticket !== data.ticket || this.exported.id !== id)
            throw new PreviewError('conflict')
          source = this.exported
        } else {
          // Only an unmodified, independently installed theme can skip Save as.
          const base = store.themeById(id)
          if (!base || base.plugin || store.state().tweaks?.[id])
            throw new PreviewError('operation_restricted')
          const { name, author, description, license, version } = base.theme
          const built = await store.buildMergedPackage(id, {
            name,
            author,
            description,
            license,
            version,
          })
          if (!built.ok) return { issue: built.error.code }
          const { files } = built.pkg
          source = {
            id,
            slug: themeSlug(name) || 'theme',
            zip: await zipThemePackageFiles(files),
            files: inventory(files),
          }
        }
        return this.publication.review(host, source)
      }
      case 'themePackagePublish':
        fields('review', 'confirmed', 'visibility', 'handle', 'notes')
        invalidUnless(data.confirmed === true)
        if (!host?.cloud?.()) return { issue: 'cloud-off' }
        return this.publication.publish(host, id, data)
      default:
        throw new PreviewError('invalid_request')
    }
  }
}
