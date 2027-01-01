import { describe, expect, it } from 'vitest'
import { haystackOf, matchesSearchWords } from './global-search'
import { foldBulk, foldText, queryWords } from './search-fold'

const matches = (text: string, query: string): boolean =>
  matchesSearchWords(haystackOf(text), queryWords(query))

describe('Hangul folding (#8766)', () => {
  it('does not find a syllable inside another that starts with the same letters', () => {
    expect(matches('강', '가')).toBe(false)
    expect(matches('서울강', '서울가')).toBe(false)
  })

  it('matches whole syllables in composed and decomposed text', () => {
    expect(matches('서울강', '서울강')).toBe(true)
    expect(matches('한강 서울강', '울강')).toBe(true)
    expect(matches('강 가', '가'.normalize('NFD'))).toBe(true)
    expect(matches('서울강'.normalize('NFD'), '서울강')).toBe(true)
    expect(matches('서울강'.normalize('NFD'), '서울가')).toBe(false)
  })

  it('reads text the same way in bulk as character by character', () => {
    for (const text of [
      '서울강 Café',
      '서울강 Café'.normalize('NFD'),
      '가\u11a8 각\u11a8 \u1100 \u1161 \u1100\u0301\u1161 ㄱㅏ',
      'ΤΕΛΟΣ 서울',
    ]) {
      expect(foldBulk(text)).toBe(foldText(text))
    }
  })

  it('still ignores case and accents elsewhere', () => {
    expect(foldText('CAFÉ Ångström')).toBe('cafe angstrom')
    expect(matches('le Café', 'cafe')).toBe(true)
    expect(matches('le Café'.normalize('NFD'), 'café')).toBe(true)
    expect(matches('が', 'か')).toBe(true)
  })
})

describe('Greek final sigma folding (#11267)', () => {
  it('folds final sigma and medial sigma consistently across foldText and foldBulk', () => {
    for (const sample of ['ΤΕΛΟΣ', 'τέλος', 'τελος', 'τελοσ', 'ΟΔΟΣ', 'οδός', 'Σας', 'ς']) {
      expect(foldBulk(sample)).toBe(foldText(sample))
    }
    expect(foldText('ΤΕΛΟΣ')).toBe('τελοσ')
    expect(foldText('τέλος')).toBe('τελοσ')
    expect(foldText('ΟΔΟΣ')).toBe(foldText('οδός'))
    expect(foldText('ς')).toBe('σ')
  })

  it('matches uppercase and lowercase Greek words ending in sigma in both directions', () => {
    expect(matches('ΤΕΛΟΣ', 'τέλος')).toBe(true)
    expect(matches('τέλος', 'ΤΕΛΟΣ')).toBe(true)
    expect(matches('ΟΔΟΣ', 'οδος')).toBe(true)
    expect(matches('οδος', 'ΟΔΟΣ')).toBe(true)
    expect(matches('Οδός Σταδίου', 'ΟΔΟΣ')).toBe(true)
  })
})
