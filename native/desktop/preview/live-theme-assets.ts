// Theme resources cross the local GPUI pipe by reference. A client can request
// a page of the current selection or the current Theme Home preview. A page
// request never accepts a path, URL or stylesheet from the client.
import { classifyThemeAsset, validateThemeAssetBytes } from '@shared/theme-package'
import type { ThemeAssetKind } from '@shared/theme-paths'
import { THEME_ASSET_MAX_BYTES, THEME_PACKAGE_MAX_FILES } from '@shared/themes'
import type { ThemeStore } from '../../../src/host-services/themes'
import { PreviewError } from './protocol'

type Kind = Exclude<ThemeAssetKind, 'video'>
interface Entry {
  owner: string
  file: string
  kind: Kind
}

// Allow for a chosen package and the four individually selectable mix owners.
// The largest permitted single image fits with room left in a native frame.
const PAGE_BYTES = 6 * 1024 * 1024
const PAGE_FILES = 32
const MAX_REFERENCES = THEME_PACKAGE_MAX_FILES * 5

export class ThemeAssets {
  private readonly entries: Entry[] = []
  private readonly ids = new Map<string, number>()
  readonly unsupported = new Set<string>()

  get length() {
    return this.entries.length
  }

  add(owner: string, file: string | undefined, allowed: readonly Kind[]): number | null {
    if (!file) return null
    const asset = classifyThemeAsset(file)
    if (!asset.ok) throw new PreviewError('invalid_request')
    if (asset.kind === 'video' || asset.ext === '.avif') {
      this.unsupported.add(asset.kind === 'video' ? 'video' : 'avif')
      return null
    }
    if (!allowed.includes(asset.kind)) {
      this.unsupported.add('asset')
      return null
    }
    const key = owner + '\n' + file
    const previous = this.ids.get(key)
    if (previous !== undefined) return previous
    if (this.entries.length >= MAX_REFERENCES) throw new PreviewError('invalid_request')
    const id = this.entries.length
    this.entries.push({ owner, file, kind: asset.kind })
    this.ids.set(key, id)
    return id
  }

  async page(store: ThemeStore, offset: number) {
    if (!Number.isSafeInteger(offset) || offset < 0 || offset >= this.length)
      throw new PreviewError('invalid_request')
    const resources: Array<{ id: number; mime: string; bytes: string }> = []
    let used = 0
    let next = offset
    for (; next < this.entries.length && resources.length < PAGE_FILES; next++) {
      const item = this.entries[next]!
      const ceiling = THEME_ASSET_MAX_BYTES[item.kind]
      if (used + ceiling > PAGE_BYTES) break
      const result = await store.readPackageAssetBytes(item.owner, item.file)
      // Read through ThemeStore's canonical package path check and revalidate
      // contents in case a file was replaced after discovery.
      if (
        !result ||
        result.bytes.length > ceiling ||
        !validateThemeAssetBytes(item.file, result.bytes, [item.kind]).ok
      ) {
        throw new PreviewError('conflict')
      }
      used += result.bytes.length
      resources.push({ id: next, mime: result.mimeType, bytes: result.bytes.toString('base64') })
    }
    return { offset, next: next === this.entries.length ? null : next, resources }
  }
}
