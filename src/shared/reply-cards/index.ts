// Only Marketplace package validation reads the sample in card bundles. Chat uses OpenUI.
export { isBuiltInReplyCardKind, type ReplyCardMode } from './types'
export { parseReplyCard } from './parse'
export { replyCardFences } from './fences'

/** A card from the Marketplace as the list names it. */
export interface ReplyCardOffer {
  /** `<author>/<card>`. */
  name: string
  /** When to use it, as in "plans tasks with dates". */
  when: string
  columns: readonly string[]
}

/** Further cards only make the list longer to read, so a session is told of at most this many. */
export const MAX_REPLY_CARD_OFFERS = 10
