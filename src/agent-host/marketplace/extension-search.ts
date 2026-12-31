// How `search_marketplace` words what it finds: kinds, trust and what an item runs.

import type { CommunityItem } from '@shared/market-community'
import type { PublishableKind } from '@shared/market-publish'

export type SearchRiskSummary = 'theme' | 'content-only' | 'includes-mcp' | 'unknown'

export interface SearchResultItem {
  id: string
  kind: 'skill' | 'theme' | 'mcp'
  title: string
  publisher: string
  trust: 'official' | 'verified' | 'community' | 'private'
  summary: string
  installed: boolean
  riskSummary: SearchRiskSummary
  note?: string
}

export function communityKindToSearch(
  kind: CommunityItem['kind'],
): SearchResultItem['kind'] | null {
  switch (kind) {
    case 'skill':
      return 'skill'
    case 'theme':
      return 'theme'
    case 'mcp-server':
      return 'mcp'
    default:
      return null
  }
}

export function searchKindToCommunity(kind: SearchResultItem['kind']): PublishableKind {
  switch (kind) {
    case 'skill':
      return 'skill'
    case 'theme':
      return 'theme'
    case 'mcp':
      return 'mcp-server'
  }
}

/** The most a listing says it runs; one that says nothing either way is never content only. */
export function communityRiskSummary(item: CommunityItem): SearchRiskSummary {
  if (item.kind === 'theme') return 'theme'
  if (item.kind === 'skill') return 'content-only'
  if (item.kind === 'mcp-server') return 'includes-mcp'
  return 'unknown'
}

export const UNKNOWN_RISK_NOTE =
  'Its listing does not say what it runs; the install card shows what it may do.'

export function communityTrust(
  item: Pick<CommunityItem, 'official' | 'visibility'>,
): SearchResultItem['trust'] {
  if (item.visibility === 'private') return 'private'
  return item.official ? 'official' : 'community'
}
