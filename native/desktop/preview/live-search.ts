import type { ConversationHit } from '@shared/agent-host'
import { redactLogText } from '@shared/log/process-log'
import { longEnough, queryWords } from '@shared/search-fold'
import type { ServiceContext } from './live-services'
import { messageAnchor, parseEntryId, parseU32, PreviewError, toSafeErrorCode } from './protocol'

// sessions.search validates UTF-16 units and returns at most 100 candidate sessions.
const QUERY_UNITS = 200
const HOST_HITS = 100
const MAX_HITS = 50
const SNIPPET_UNITS = 200

function searchQuery(data: unknown): string {
  if (!data || typeof data !== 'object' || Array.isArray(data))
    throw new PreviewError('invalid_request')
  if (!('action' in data) || data.action !== 'search') throw new PreviewError('unsupported_op')
  if (Object.keys(data).some((key) => key !== 'action' && key !== 'query'))
    throw new PreviewError('unexpected_field')
  if (!('query' in data) || typeof data.query !== 'string')
    throw new PreviewError('invalid_request')
  if (data.query.length > QUERY_UNITS) throw new PreviewError('text_too_long')
  if (/[\p{Cc}\ud800-\udfff]/u.test(data.query)) throw new PreviewError('invalid_request')
  const query = data.query.trim()
  if (!longEnough(queryWords(query))) throw new PreviewError('invalid_request')
  return query
}

type Hit = Pick<ConversationHit, 'sessionId' | 'snippet' | 'matches'> & { anchor: string }

function projectHit(hit: ConversationHit, sessionId: string): Hit {
  const { role, matches, entryId } = hit
  if (
    !parseEntryId(entryId) ||
    (role !== 'user' && role !== 'agent') ||
    typeof hit.snippet !== 'string' ||
    (matches !== undefined && !parseU32(matches))
  )
    throw new PreviewError('request_failed')

  // Mask before clipping. Keep the wire text single-line and valid for Rust's JSON decoder.
  const text = redactLogText(hit.snippet)
    .replace(/[\ud800-\udfff]/gu, '\uFFFD')
    .replace(/[\s\p{Cc}\u202a-\u202e\u2066-\u2069]+/gu, ' ')
    .trim()
  if (!text) throw new PreviewError('request_failed')
  const snippet =
    text.length <= SNIPPET_UNITS
      ? text
      : text.slice(0, SNIPPET_UNITS - 1).replace(/[\ud800-\udbff]$/, '') + '…'
  return {
    sessionId,
    anchor: messageAnchor(sessionId, entryId),
    snippet,
    ...(matches === undefined ? {} : { matches }),
  }
}

export class SearchService {
  constructor(private readonly ctx: ServiceContext) {}

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    const query = searchQuery(data)
    try {
      const result = await this.ctx.port.request('sessions.search', { query })
      if (!Array.isArray(result.hits)) throw new PreviewError('request_failed')
      const hits: Hit[] = []
      const seen = new Set<string>()
      let limited = false
      for (const hit of result.hits.slice(0, HOST_HITS)) {
        // Visibility can change while the index is being read. Never use the active
        // replica binding here: unopened catalog entries have no binding yet.
        const key = parseEntryId(hit?.sessionId)
        if (
          !key ||
          /[\ud800-\udfff]/u.test(key) ||
          hit.archived ||
          hit.summary?.archivedAt != null ||
          seen.has(key) ||
          !this.ctx.listed(key) ||
          redactLogText(key) !== key
        )
          continue
        if (hits.length === MAX_HITS) {
          limited = true
          break
        }
        hits.push(projectHit(hit, key))
        seen.add(key)
      }
      // Index progress counts include sessions outside this window's catalog.
      return { hits, indexing: result.indexing != null, limited }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }
}
