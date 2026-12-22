// What a search of the stored messages shows of a match: the text around it, on one line.
// Delegates Unicode folding, UTF-16 offset mapping, and surrogate-safe cutting to Rust.

import { ASCII_SIMPLE_LOWER, resolveNativeSearchKernel } from './native-search'

/**
 * The part of `text` around the first occurrence of `word` in `folded`, the same text as
 * `foldBulk` reads it, with its whitespace made single spaces and an ellipsis at each cut end.
 */
export function snippetOf(text: string, folded: string, word: string): string {
  return resolveNativeSearchKernel().buildSearchSnippet(text, folded, word, ASCII_SIMPLE_LOWER)
}
