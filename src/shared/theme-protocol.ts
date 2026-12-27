export const THEME_TWEAK_ASSET_PREFIX = 'assets/tweaks/'

export function isThemeTweakAssetPath(assetPath: string): boolean {
  return assetPath.startsWith(THEME_TWEAK_ASSET_PREFIX)
}

const MEDIA_MIME_BY_EXT: Readonly<Record<string, string>> = {
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.gif': 'image/gif',
  '.avif': 'image/avif',
  '.svg': 'image/svg+xml',
  '.mp4': 'video/mp4',
  '.webm': 'video/webm',
  '.woff2': 'font/woff2',
  '.ttf': 'font/ttf',
  '.otf': 'font/otf',
  '.wav': 'audio/wav',
  '.mp3': 'audio/mpeg',
  '.ogg': 'audio/ogg',
  '.m4a': 'audio/mp4',
  '.flac': 'audio/flac',
}

function assetExtension(assetPath: string): string {
  const slash = assetPath.lastIndexOf('/')
  const name = slash >= 0 ? assetPath.slice(slash + 1) : assetPath
  const dot = name.lastIndexOf('.')
  return dot > 0 ? name.slice(dot).toLowerCase() : ''
}

/** Strict MIME type for a validated package asset, with explicit opt-in for code JSON. */
export function themeAssetMimeType(
  assetPath: string,
  options: { allowCode?: boolean } = {},
): string | null {
  const ext = assetExtension(assetPath)
  if (options.allowCode && ext === '.json') return 'application/json'
  return MEDIA_MIME_BY_EXT[ext] ?? null
}
