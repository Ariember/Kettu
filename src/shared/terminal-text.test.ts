import { describe, expect, it } from 'vitest'
import { plainTail } from './terminal-text'

describe('plainTail', () => {
  it('counts visible lines after multiline OSC, overwrites and trailing padding', () => {
    const text =
      'older\r\n\x1b]0;title\nhidden\x07\x1b[32mok\x1b[0m\r\n \nold\rnext!\b\r\x1b[0m\n \n'
    expect(plainTail(text, 3)).toBe('ok\n\nnext')
    expect(plainTail(text, 2)).toBe('next')
    expect(plainTail('ready\r\npending\r', 1)).toBe('ready')
  })

  it('keeps the character limit and hides the rest of an unterminated OSC', () => {
    const line = 'x'.repeat(64 * 1024)
    expect(plainTail('before\n' + line + '\x1b]52;c;\nprivate', 2)).toBe(line)
  })
})
