import {
  HOST_MENTION_LIMIT,
  hostMentionToken,
  isHostPlatform,
  serializeHostMentionsPrompt,
  type HostMentionRef,
} from '@shared/host-mentions'
import { PreviewError } from './protocol'

const HOST_KEYS = new Set(['marker', 'hostId', 'name', 'hostName', 'platform', 'status'])

function validLabel(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    value.length <= 128 &&
    value.trim().length > 0 &&
    !/[\p{Cc}\ud800-\udfff]/u.test(value)
  )
}

export function validHostBinding(marker: unknown, hostId: unknown): marker is string {
  return (
    typeof marker === 'string' &&
    /^\[@[^[\]\p{Cc}\ud800-\udfff]{1,144}\]$/u.test(marker) &&
    (hostId === null || (validLabel(hostId) && !hostId.includes('`')))
  )
}

// Keep arbitrary text, including literal shared-format tokens, inert. The native
// picker binds only explicit selections and the shared serializer owns the wire format.
export function expandComputerMentions(text: string, raw: unknown): string {
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > HOST_MENTION_LIMIT) {
    throw new PreviewError('invalid_request')
  }
  const refs: HostMentionRef[] = []
  const reserved = new Set([...text.matchAll(/\[\[host:(gpui\d+)\]\]/g)].map((m) => m[1]))
  let next = 0
  let hits = 0
  for (const item of raw) {
    if (typeof item !== 'object' || !item || Array.isArray(item)) {
      throw new PreviewError('invalid_request')
    }
    const { marker, hostId, name, hostName, platform, status } = item as Record<string, unknown>
    if (
      Object.keys(item).some((key) => !HOST_KEYS.has(key)) ||
      !validHostBinding(marker, hostId) ||
      (hostId !== null && typeof hostId !== 'string') ||
      !validLabel(name) ||
      (hostName !== undefined && !validLabel(hostName)) ||
      !isHostPlatform(platform) ||
      (status !== 'online' && status !== 'standby') ||
      !text.includes(marker)
    ) {
      throw new PreviewError('invalid_request')
    }
    let id: string
    do {
      id = 'gpui' + ++next
    } while (reserved.has(id))
    text = text.replaceAll(marker, () => {
      if (++hits > HOST_MENTION_LIMIT) throw new PreviewError('invalid_request')
      return hostMentionToken(id)
    })
    refs.push({
      kind: 'host',
      id,
      hostId,
      name,
      platform,
      status,
      ...(hostName !== undefined && { hostName }),
    })
  }
  return serializeHostMentionsPrompt(text, refs)
}
