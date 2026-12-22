// Native host-kernel bridge for synchronous search message extraction,
// Unicode folding, snippet generation, and UTF-16 match span counting.

import { hostKernel } from '../native-kernel'
import type { IndexedMessage } from './messages'

export const ASCII_SIMPLE_LOWER = 'I'.toLocaleLowerCase() === 'i'

export interface NativeIndexedMessage {
  pos: number
  entryId: string
  role: string
  text: string
  isGlobal: boolean
}

export interface NativeMessageChanges {
  upserts: NativeIndexedMessage[]
  removed: number[]
  deferred: number[]
}

export interface NativeSearchTextSpan {
  start: number
  end: number
}

export interface NativeSearchKernel {
  extractSearchMessageText(entryJson: string): string
  isSearchGlobalToolCard(entryJson: string): boolean
  isSearchDeferredEntry(entryJson: string): boolean
  extractSearchIndexedMessage(
    pos: number,
    entryJson: string,
    includeStreaming?: boolean | null,
  ): NativeIndexedMessage | null
  extractSearchMessageChanges(entriesJson: string): NativeMessageChanges
  foldSearchText(text: string, asciiSimpleLower?: boolean | null): string
  buildSearchSnippet(
    text: string,
    folded: string,
    word: string,
    asciiSimpleLower?: boolean | null,
  ): string
  countSearchMatchSpans(folded: string, words: readonly string[], limit?: number | null): number
  matchSearchSpansUtf16(
    folded: string,
    words: readonly string[],
    limit?: number | null,
  ): NativeSearchTextSpan[]
}

const REQUIRED_SEARCH_KERNEL_METHODS = [
  'extractSearchMessageText',
  'isSearchGlobalToolCard',
  'isSearchDeferredEntry',
  'extractSearchIndexedMessage',
  'extractSearchMessageChanges',
  'foldSearchText',
  'buildSearchSnippet',
  'countSearchMatchSpans',
  'matchSearchSpansUtf16',
] as const

export function resolveNativeSearchKernel(
  override?: Partial<NativeSearchKernel>,
): NativeSearchKernel {
  const candidate = override ?? hostKernel()
  for (const method of REQUIRED_SEARCH_KERNEL_METHODS) {
    if (typeof candidate[method] !== 'function') {
      throw new Error(`The native host kernel does not expose ${method}`)
    }
  }
  return candidate as NativeSearchKernel
}

export function fromNativeIndexedMessage(raw: NativeIndexedMessage): IndexedMessage {
  const role: 'user' | 'agent' = raw.role === 'user' ? 'user' : 'agent'
  return raw.isGlobal
    ? { pos: raw.pos, entryId: raw.entryId, role, text: raw.text }
    : { pos: raw.pos, entryId: raw.entryId, role, text: raw.text, global: false }
}
