import { isMediaType, OFFICE_PREVIEW_LIMIT } from '@shared/media'
import { parseEntryId, parseU32 } from './protocol'
import { workingPath } from './working'

// One reply must fit the 1 MiB web surface message after base64 encoding.
export const VIEWER_PART_BYTES = 512 * 1024
export const VIEWER_PDF_LIMIT = OFFICE_PREVIEW_LIMIT
// Only one in-memory player can be open in a Files workspace.
export const VIEWER_PLAYER_LIMIT = 128 * 1024 * 1024
export const VIEWER_TTL_MS = 30_000

export const VIEWER_SENSITIVE_FILE_RE =
  /(?:^|\/)(?:\.env(?:\..*)?|\.npmrc|\.netrc|\.pypirc|\.git-credentials|\.ssh\/.*|\.aws\/credentials|id_(?:rsa|dsa|ecdsa|ed25519)|credentials\.json|[^/]+\.(?:pem|key|p12|pfx))$/i

const UUID_V4_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i
const SHA256_LOWER_HEX_RE = /^[a-f0-9]{64}$/
const UNSAFE_ROOT_CHARS_RE = /[\p{Cc}\p{Cs}\u202a-\u202e\u2066-\u2069]/u
const BIDI_CHARS_RE = /[\u202a-\u202e\u2066-\u2069]/u
const MAX_VIEWER_ROOT_CHARS = 4096

const VIEWER_RESUME_KEYS: ReadonlySet<string> = new Set([
  'id',
  'session',
  'project',
  'root',
  'path',
  'stream',
  'mimeType',
  'size',
  'offset',
  'sha256',
  'expiresAt',
])

export interface ViewerResume {
  id: number
  session: string | null
  project: string
  root: string
  path: string
  stream: string
  mimeType: string
  size: number
  offset: number
  sha256: string
  expiresAt: number
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function isSafeViewerRootPath(value: unknown): value is string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_VIEWER_ROOT_CHARS ||
    UNSAFE_ROOT_CHARS_RE.test(value) ||
    value.startsWith('kettu-host:') ||
    value.startsWith('//') ||
    value.startsWith('\\\\') ||
    value.startsWith('\\??\\')
  ) {
    return false
  }
  if (!(value.startsWith('/') || /^[a-z]:[\\/]/i.test(value))) return false
  return !value.split(/[\\/]+/).includes('..')
}

export function isViewerMimeType(value: unknown): value is string {
  return (
    isMediaType(value) &&
    (value === 'application/pdf' || value.startsWith('audio/') || value.startsWith('video/'))
  )
}

export function viewerSizeLimitForMime(mimeType: string): number {
  return mimeType === 'application/pdf' ? VIEWER_PDF_LIMIT : VIEWER_PLAYER_LIMIT
}

export function parseViewerResume(value: unknown): ViewerResume {
  if (!isPlainObject(value)) throw new Error('Invalid desktop viewer')
  const keys = Object.keys(value)
  if (keys.length !== VIEWER_RESUME_KEYS.size) throw new Error('Invalid desktop viewer')
  for (const key of keys) {
    if (!VIEWER_RESUME_KEYS.has(key)) throw new Error('Invalid desktop viewer')
  }

  const id = parseU32(value.id)
  if (id === undefined) throw new Error('Invalid desktop viewer')

  let session: string | null
  if (value.session === null) {
    session = null
  } else if (
    typeof value.session === 'string' &&
    parseEntryId(value.session) === value.session &&
    !/\p{Cs}/u.test(value.session)
  ) {
    session = value.session
  } else {
    throw new Error('Invalid desktop viewer')
  }

  const { project, root, path, stream, mimeType, size, offset, sha256, expiresAt } = value
  if (!isSafeViewerRootPath(project) || !isSafeViewerRootPath(root)) {
    throw new Error('Invalid desktop viewer')
  }
  if (
    typeof path !== 'string' ||
    !workingPath(path) ||
    path.includes('\\') ||
    BIDI_CHARS_RE.test(path) ||
    VIEWER_SENSITIVE_FILE_RE.test(path)
  ) {
    throw new Error('Invalid desktop viewer')
  }
  if (typeof stream !== 'string' || !UUID_V4_RE.test(stream)) {
    throw new Error('Invalid desktop viewer')
  }
  if (!isViewerMimeType(mimeType)) {
    throw new Error('Invalid desktop viewer')
  }
  const limit = viewerSizeLimitForMime(mimeType)
  if (
    typeof size !== 'number' ||
    !Number.isSafeInteger(size) ||
    size <= VIEWER_PART_BYTES ||
    size > limit
  ) {
    throw new Error('Invalid desktop viewer')
  }
  if (
    typeof offset !== 'number' ||
    !Number.isSafeInteger(offset) ||
    offset <= 0 ||
    offset >= size ||
    offset % VIEWER_PART_BYTES !== 0
  ) {
    throw new Error('Invalid desktop viewer')
  }
  if (typeof sha256 !== 'string' || !SHA256_LOWER_HEX_RE.test(sha256)) {
    throw new Error('Invalid desktop viewer')
  }
  if (typeof expiresAt !== 'number' || !Number.isSafeInteger(expiresAt) || expiresAt <= 0) {
    throw new Error('Invalid desktop viewer')
  }

  return {
    id,
    session,
    project,
    root,
    path,
    stream,
    mimeType,
    size,
    offset,
    sha256,
    expiresAt,
  }
}
