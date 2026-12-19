// Run alone with `node native/desktop/preview/live-terminal-binding.test.mjs`.
// Verifies trusted local host:terminal-call / host:terminal-turn-ended bridging,
// exact-once settlement across unbind/close/failures, and CommonMark/GFM reply command
// extraction & validation without running any real shell commands or touching user files.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { setImmediate } from 'node:timers/promises'

function makeHost() {
  const answers = []
  return {
    answers,
    host: {
      terminalResult(callId, answer) {
        answers.push([callId, answer])
      },
    },
  }
}

export async function verifyLiveTerminalBinding(mod) {
  const {
    LiveTerminalBinding,
    answerUnboundTerminalCall,
    extractReplyCommands,
    hasReplyCommandInMarkdown,
  } = mod

  // 1. Standalone unbound fallback answers host:terminal-call immediately without hanging,
  //    rejects malformed calls with failed, ignores turn-ended, and ignores unrelated messages.
  {
    const { answers, host } = makeHost()
    assert.equal(
      answerUnboundTerminalCall(host, {
        type: 'host:terminal-call',
        callId: 1,
        call: { kind: 'list', sessionId: 's1' },
      }),
      true,
    )
    assert.equal(
      answerUnboundTerminalCall(host, {
        type: 'host:terminal-call',
        callId: 2,
        call: { kind: 'bogus', sessionId: 's1' },
      }),
      true,
    )
    assert.equal(
      answerUnboundTerminalCall(host, {
        type: 'host:terminal-turn-ended',
        sessionId: 's1',
      }),
      true,
    )
    assert.equal(
      answerUnboundTerminalCall(host, {
        type: 'host:open-browser',
        callId: 3,
      }),
      false,
    )
    assert.equal(answers.length, 2)
    assert.equal(answers[0][0], 1)
    assert.equal(answers[0][1].error.code, 'unavailable')
    assert.equal(answers[1][0], 2)
    assert.equal(answers[1][1].error.code, 'failed')
  }

  // 2. Unbound LiveTerminalBinding rejects calls immediately; binding lazily calls get() on first
  //    host:terminal-call and uses peek() (without eager creation) for host:terminal-turn-ended.
  {
    const binding = new LiveTerminalBinding()
    const { answers, host } = makeHost()

    assert.equal(
      binding.handle(host, {
        type: 'host:terminal-call',
        callId: 10,
        call: { kind: 'list', sessionId: 's1' },
      }),
      true,
    )
    assert.equal(answers.length, 1)
    assert.equal(answers[0][0], 10)
    assert.equal(answers[0][1].error.code, 'unavailable')

    let created = 0
    let service = null
    const seenCalls = []
    const turnEndedSessions = []
    const unbind = binding.bind({
      get() {
        if (!service) {
          created += 1
          service = {
            async agentCall(call) {
              seenCalls.push(call)
              return { result: { kind: 'list', terminals: [] } }
            },
            turnEnded(sessionId) {
              turnEndedSessions.push(sessionId)
            },
          }
        }
        return service
      },
      peek() {
        return service
      },
    })

    // turn-ended before first call does not eagerly instantiate TerminalService.
    assert.equal(
      binding.handle(host, { type: 'host:terminal-turn-ended', sessionId: 's-before' }),
      true,
    )
    assert.equal(created, 0)
    assert.deepEqual(turnEndedSessions, [])

    // First host:terminal-call lazily creates once and routes to the instance.
    assert.equal(
      binding.handle(host, {
        type: 'host:terminal-call',
        callId: 11,
        call: { kind: 'list', sessionId: 's1' },
      }),
      true,
    )
    await setImmediate()
    assert.equal(created, 1)
    assert.equal(seenCalls.length, 1)
    assert.equal(answers.length, 2)
    assert.deepEqual(answers[1], [11, { result: { kind: 'list', terminals: [] } }])

    // Now turn-ended reaches the exact same created instance.
    binding.handle(host, { type: 'host:terminal-turn-ended', sessionId: 's1' })
    assert.deepEqual(turnEndedSessions, ['s1'])

    unbind()
    // After unbind, calls are rejected and turn-ended is ignored.
    binding.handle(host, {
      type: 'host:terminal-call',
      callId: 12,
      call: { kind: 'list', sessionId: 's1' },
    })
    binding.handle(host, { type: 'host:terminal-turn-ended', sessionId: 's1' })
    assert.equal(answers.length, 3)
    assert.equal(answers[2][0], 12)
    assert.equal(answers[2][1].error.code, 'unavailable')
    assert.deepEqual(turnEndedSessions, ['s1'])

    await binding.close()
  }

  // 3. Exact-once settlement on close() / unbind() with an in-flight call: never hangs, never double-answers.
  {
    const binding = new LiveTerminalBinding()
    const { answers, host } = makeHost()
    const gate = Promise.withResolvers()
    const unbind = binding.bind({
      get() {
        return {
          agentCall() {
            return gate.promise
          },
          turnEnded() {},
        }
      },
    })

    binding.handle(host, {
      type: 'host:terminal-call',
      callId: 20,
      call: { kind: 'wait', sessionId: 's1', terminalId: 't1', lines: 50 },
    })
    await setImmediate()
    assert.equal(answers.length, 0)

    // Unbind settles callId 20 immediately without waiting for gate.
    unbind()
    assert.equal(answers.length, 1)
    assert.equal(answers[0][0], 20)
    assert.equal(answers[0][1].error.code, 'unavailable')

    // Late resolution of the in-flight promise must NOT double-answer.
    gate.resolve({ result: { kind: 'list', terminals: [] } })
    await setImmediate()
    assert.equal(answers.length, 1)

    // Repeat test with close() settling a hung call immediately without blocking close().
    const gate2 = Promise.withResolvers()
    binding.bind({
      get() {
        return {
          agentCall() {
            return gate2.promise
          },
          turnEnded() {},
        }
      },
    })
    binding.handle(host, {
      type: 'host:terminal-call',
      callId: 21,
      call: { kind: 'wait', sessionId: 's1', terminalId: 't1', lines: 50 },
    })
    await setImmediate()
    await binding.close()
    assert.equal(answers.length, 2)
    assert.equal(answers[1][0], 21)
    assert.equal(answers[1][1].error.code, 'unavailable')

    gate2.reject(new Error('secret raw exception with token=abc'))
    await setImmediate()
    assert.equal(answers.length, 2)

    // Post-close bind is a no-op and post-close calls settle unavailable immediately.
    binding.bind({
      get() {
        throw new Error('must not be called after close')
      },
    })
    binding.handle(host, {
      type: 'host:terminal-call',
      callId: 22,
      call: { kind: 'list', sessionId: 's1' },
    })
    assert.equal(answers.length, 3)
    assert.equal(answers[2][0], 22)
    assert.equal(answers[2][1].error.code, 'unavailable')
  }

  // 4. Exceptions and malformed answers from agentCall never leak raw error text.
  {
    const binding = new LiveTerminalBinding()
    const { answers, host } = makeHost()
    let mode = 'throw'
    binding.bind({
      get() {
        return {
          async agentCall() {
            if (mode === 'throw') throw new Error('SECRET_TOKEN_XYZ_DO_NOT_LEAK')
            return { unexpected: true }
          },
          turnEnded() {},
        }
      },
    })
    binding.handle(host, {
      type: 'host:terminal-call',
      callId: 30,
      call: { kind: 'list', sessionId: 's1' },
    })
    await setImmediate()
    assert.equal(answers.length, 1)
    assert.equal(answers[0][1].error.code, 'failed')
    assert.equal(JSON.stringify(answers[0]).includes('SECRET_TOKEN_XYZ'), false)

    mode = 'malformed'
    binding.handle(host, {
      type: 'host:terminal-call',
      callId: 31,
      call: { kind: 'list', sessionId: 's1' },
    })
    await setImmediate()
    assert.equal(answers.length, 2)
    assert.equal(answers[1][1].error.code, 'failed')
    await binding.close()
  }

  // 5. Reply command Markdown AST extraction and strict verification.
  {
    const F = '`'.repeat(3)
    const F4 = '`'.repeat(4)

    // POSIX shell tags + multi-line + CRLF normalization + whole-block match only (no substring).
    const posixMd = [
      'Run this:',
      `${F}sh title="check.sh"`,
      'echo first',
      'echo second',
      F,
      '',
      `${F}bash`,
      'printf "ok"',
      F,
      '',
      `${F}zsh`,
      'ls -la',
      F,
      '',
      `${F}shell`,
      'pwd',
      F,
    ].join('\r\n')

    assert.equal(hasReplyCommandInMarkdown(posixMd, 'echo first\necho second', 'linux'), true)
    assert.equal(hasReplyCommandInMarkdown(posixMd, 'echo first\r\necho second', 'linux'), true)
    assert.equal(hasReplyCommandInMarkdown(posixMd, 'printf "ok"', 'darwin'), true)
    assert.equal(hasReplyCommandInMarkdown(posixMd, 'ls -la', 'darwin'), true)
    assert.equal(hasReplyCommandInMarkdown(posixMd, 'pwd', 'win32'), true)
    // Substring of a multiline block MUST be rejected.
    assert.equal(hasReplyCommandInMarkdown(posixMd, 'echo first', 'linux'), false)
    assert.equal(hasReplyCommandInMarkdown(posixMd, 'echo second', 'linux'), false)
    // Extra trailing newline mismatch MUST be rejected.
    assert.equal(hasReplyCommandInMarkdown(posixMd, 'pwd\n', 'linux'), false)

    // Transcript languages extract ONLY `$ ` prefixed lines.
    const transcriptMd = [
      `${F}console`,
      '$ npm ci',
      'added 12 packages',
      '$HOME/not-a-prompt',
      '$ npm test',
      'PASS',
      F,
      '',
      '~~~shell-session',
      '$ git status',
      'On branch main',
      '~~~',
      '',
      `${F}shellsession`,
      '$ whoami',
      'alice',
      F,
    ].join('\n')

    assert.equal(hasReplyCommandInMarkdown(transcriptMd, 'npm ci\nnpm test', 'linux'), true)
    assert.equal(hasReplyCommandInMarkdown(transcriptMd, 'git status', 'darwin'), true)
    assert.equal(hasReplyCommandInMarkdown(transcriptMd, 'whoami', 'win32'), true)
    assert.equal(hasReplyCommandInMarkdown(transcriptMd, 'npm ci', 'linux'), false)
    assert.equal(hasReplyCommandInMarkdown(transcriptMd, 'added 12 packages', 'linux'), false)
    assert.equal(hasReplyCommandInMarkdown(transcriptMd, '$ npm ci', 'linux'), false)

    // Windows-only tags work ONLY on win32.
    for (const tag of ['powershell', 'pwsh', 'ps1', 'cmd', 'bat', 'PowerShell']) {
      const winMd = `${F}${tag}\nWrite-Host ok\n${F}`
      assert.equal(
        hasReplyCommandInMarkdown(winMd, 'Write-Host ok', 'win32'),
        true,
        `${tag} must be allowed on win32`,
      )
      assert.equal(
        hasReplyCommandInMarkdown(winMd, 'Write-Host ok', 'darwin'),
        false,
        `${tag} must be rejected on darwin`,
      )
      assert.equal(
        hasReplyCommandInMarkdown(winMd, 'Write-Host ok', 'linux'),
        false,
        `${tag} must be rejected on linux`,
      )
    }

    // Disallowed fences, untagged fences, indented code, inline code, and fake nested fences.
    const nonShellMd = [
      'Inline `echo inline`',
      '',
      '    echo indented_code_block',
      '',
      `${F}`,
      'echo untagged',
      F,
      '',
      `${F}python`,
      'print("hi")',
      F,
      '',
      `${F4}markdown`,
      `${F}sh`,
      'echo nested_fake',
      F,
      F4,
    ].join('\n')
    assert.equal(extractReplyCommands(nonShellMd, 'win32').size, 0)
    assert.equal(hasReplyCommandInMarkdown(nonShellMd, 'echo inline', 'win32'), false)
    assert.equal(hasReplyCommandInMarkdown(nonShellMd, 'echo indented_code_block', 'win32'), false)
    assert.equal(hasReplyCommandInMarkdown(nonShellMd, 'echo untagged', 'win32'), false)
    assert.equal(hasReplyCommandInMarkdown(nonShellMd, 'echo nested_fake', 'win32'), false)

    // Blockquote, list item, and indented fences extract cleanly without container prefixes.
    const containerMd = [
      `> ${F}sh`,
      '> echo from_quote_1',
      '> echo from_quote_2',
      `> ${F}`,
      '',
      '- step:',
      '',
      `  ${F}sh`,
      '  echo from_list_1',
      '  echo from_list_2',
      `  ${F}`,
      '',
      `  ${F}sh`,
      '  echo indented_fence',
      '    echo deeper',
      `  ${F}`,
    ].join('\n')
    assert.equal(
      hasReplyCommandInMarkdown(containerMd, 'echo from_quote_1\necho from_quote_2', 'linux'),
      true,
    )
    assert.equal(
      hasReplyCommandInMarkdown(containerMd, 'echo from_list_1\necho from_list_2', 'linux'),
      true,
    )
    assert.equal(
      hasReplyCommandInMarkdown(containerMd, 'echo indented_fence\n  echo deeper', 'linux'),
      true,
    )

    // Single trailing blank line inside balanced fences (including multiline, CRLF, and
    // `$ ` transcript) must match the exact command produced by GPUI and parseRunReplyRequest.
    const trailingBlankSh = `${F}sh\necho first\necho second\n\n${F}`
    const trailingBlankCrlf = `${F}bash\r\necho first\r\necho second\r\n\r\n${F}`
    const trailingBlankTranscript = `${F}console\r\n$ npm test\r\nPASS\r\n\r\n${F}`
    assert.equal(
      hasReplyCommandInMarkdown(trailingBlankSh, 'echo first\necho second', 'linux'),
      true,
    )
    assert.equal(hasReplyCommandInMarkdown(trailingBlankSh, 'echo first', 'linux'), false)
    assert.equal(
      hasReplyCommandInMarkdown(trailingBlankCrlf, 'echo first\necho second', 'linux'),
      true,
    )
    assert.equal(hasReplyCommandInMarkdown(trailingBlankTranscript, 'npm test', 'linux'), true)

    // Unclosed EOF fences (including transcripts, containers, and shorter closing ticks)
    // must be rejected while preserving earlier balanced fences visible to the user.
    const unclosedCases = [
      [`${F}sh\necho unclosed_nl\n`, 'echo unclosed_nl'],
      [`${F}sh\necho unclosed_eof`, 'echo unclosed_eof'],
      [`${F}console\n$ echo unclosed_console\nout\n`, 'echo unclosed_console'],
      [`~~~shell-session\n$ echo unclosed_tilde\n`, 'echo unclosed_tilde'],
      [`${F}shellsession\n$ echo unclosed_ss`, 'echo unclosed_ss'],
      [`> ${F}sh\n> echo unclosed_quote\n`, 'echo unclosed_quote'],
      [`- step\n\n  ${F}sh\n  echo unclosed_list\n`, 'echo unclosed_list'],
      [`${F4}sh\necho shorter_close\n${F}`, 'echo shorter_close'],
    ]
    for (const [src, cmd] of unclosedCases) {
      assert.equal(
        hasReplyCommandInMarkdown(src, cmd, 'win32'),
        false,
        `unclosed EOF fence must be rejected: ${JSON.stringify(src)}`,
      )
      assert.equal(extractReplyCommands(src, 'win32').size, 0)
    }

    const mixedBalancedAndUnclosed = [
      `${F}sh`,
      'echo balanced_shell',
      F,
      '',
      `${F}console`,
      '$ echo balanced_transcript',
      'ok',
      F,
      '',
      `${F}console`,
      '$ echo trailing_unclosed',
    ].join('\n')
    assert.equal(
      hasReplyCommandInMarkdown(mixedBalancedAndUnclosed, 'echo balanced_shell', 'linux'),
      true,
    )
    assert.equal(
      hasReplyCommandInMarkdown(mixedBalancedAndUnclosed, 'echo balanced_transcript', 'linux'),
      true,
    )
    assert.equal(
      hasReplyCommandInMarkdown(mixedBalancedAndUnclosed, 'echo trailing_unclosed', 'linux'),
      false,
    )

    // Control characters, lone CR, bidi/zero-width obfuscation, Unicode tags, and unpaired surrogates.
    const unsafeCommands = [
      'echo safe\rrm -rf /',
      'echo \x1b[31mred',
      'echo \x00null',
      'echo \u200bhidden',
      'echo \u202ebidi',
      'echo \u2066isolate',
      'echo \ufeffbom',
      'echo \u{E0001}tag',
      'echo \ud800surrogate',
      '   \n\t  ',
    ]
    for (const bad of unsafeCommands) {
      const md = `${F}sh\n${bad}\n${F}`
      assert.equal(
        hasReplyCommandInMarkdown(md, bad, 'win32'),
        false,
        `unsafe command must be rejected: ${JSON.stringify(bad)}`,
      )
    }
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    configFile: false,
    envDir: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const { module } = await runnerImport(
    path.join(import.meta.dirname, 'live-terminal-binding.ts'),
    opts,
  )
  await verifyLiveTerminalBinding(module)
  console.log('Live terminal binding checks passed.')
}
