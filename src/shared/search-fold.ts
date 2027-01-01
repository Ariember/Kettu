// Case and accent folding for host queries and workspace search.

const ASCII_SIMPLE_LOWER = 'I'.toLocaleLowerCase() === 'i'
const FINAL_SIGMA = /\u03c2/g
const MEDIAL_SIGMA = '\u03c3'

function isFastFoldable(text: string): boolean {
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i)
    if (code < 0x80 || (code >= 0x4e00 && code <= 0x9fff)) continue
    return false
  }
  return true
}

// Hangul syllables stay whole: taken apart into letters, one syllable would match the start of
// another and the match would end inside a character. Decomposed text is put together instead.
const HANGUL_LETTERS = /[\u1100-\u11ff]+/g

function isHangulSyllable(code: number): boolean {
  return code >= 0xac00 && code <= 0xd7a3
}

/** The syllable a Hangul vowel or final consonant completes after `before`, or null. */
function joinHangul(before: string, char: string): string | null {
  const code = char.charCodeAt(0)
  if (code < 0x1161 || code > 0x11c2 || before === '') return null
  const joined = (before + char).normalize('NFC')
  return joined.length === 1 ? joined : null
}

function foldChar(char: string): string {
  if (isHangulSyllable(char.charCodeAt(0))) return char
  return char
    .normalize('NFD')
    .replace(/\p{M}/gu, '')
    .toLocaleLowerCase()
    .replace(FINAL_SIGMA, MEDIAL_SIGMA)
}

/** The text as matching reads it: no case, no accents. */
export function foldText(text: string): string {
  if (isFastFoldable(text)) {
    return ASCII_SIMPLE_LOWER ? text.toLowerCase() : text.toLocaleLowerCase()
  }
  let folded = ''
  // The last folded character, held back while a Hangul letter may still join it.
  let last = ''
  for (const char of text) {
    const joined = joinHangul(last, char)
    if (joined !== null) {
      last = joined
    } else {
      const next = foldChar(char)
      if (next !== '') {
        folded += last
        last = next
      }
    }
  }
  return folded + last
}

/** Fold long texts in bulk for substring searches. */
export function foldBulk(text: string): string {
  if (text.length === 0) return ''
  if (isFastFoldable(text)) {
    return ASCII_SIMPLE_LOWER ? text.toLowerCase() : text.toLocaleLowerCase()
  }
  const stripped = text
    .normalize('NFD')
    .replace(/\p{M}/gu, '')
    .replace(HANGUL_LETTERS, (letters) => letters.normalize('NFC'))
  // Normalize final sigma (U+03C2) to medial sigma (U+03C3) so whole-string and per-character
  // folding match uppercase and lowercase Greek words ending in sigma in both directions.
  return stripped.toLocaleLowerCase().replace(FINAL_SIGMA, MEDIAL_SIGMA)
}

/** The words of a query, folded. */
export function queryWords(query: string): string[] {
  return foldText(query).split(/\s+/).filter(Boolean)
}

/** A Search query needs at least this many characters, of every word together. */
const CONVERSATION_QUERY_MIN = 2

/** Maximum highlighted or counted match spans per message entry. */
export const MAX_MATCH_SPANS = 2_000

/** Whether the words of a query are enough to search the conversations for. */
export function longEnough(words: readonly string[]): boolean {
  return Array.from(words.join('')).length >= CONVERSATION_QUERY_MIN
}
