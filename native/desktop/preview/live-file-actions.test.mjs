// Run alone with `node native/desktop/preview/live-file-actions.test.mjs`.
// Uses only injected command/stat doubles; never deletes user files, opens OS windows, or touches Recycle Bin.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

const SECRET_CANARY = 'secret-file-action-canary-9182'

function decodeBase64Json(raw) {
  assert.equal(typeof raw, 'string')
  return JSON.parse(Buffer.from(raw, 'base64').toString('utf8'))
}

export async function verifyLiveFileActions(mod) {
  const {
    INVALID_TRASH_PATHS,
    MAX_TRASH_PATHS,
    TRASH_FAILED,
    TRASH_NOT_FOUND,
    TRASH_TIMED_OUT,
    TRASH_TOO_LARGE,
    TRASH_UNAVAILABLE,
    WINDOWS_OPEN_SCRIPT,
    WINDOWS_REVEAL_SCRIPT,
    WINDOWS_TRASH_MAX_PATH_LENGTH,
    WINDOWS_TRASH_SCRIPT,
    isSafeOpenableFilePath,
    openLocalPath,
    revealLocalPath,
    trashLocalPaths,
    validateLocalActionPath,
  } = mod

  // 1. Path validation across Windows, macOS, Linux, and unsupported platforms.
  {
    // Windows valid paths (including spaces, commas, quotes, metacharacters, CJK).
    assert.equal(
      validateLocalActionPath("c:/Users/Alice/测试 (1)/a'b,c$d&e.txt", 'win32'),
      "C:\\Users\\Alice\\测试 (1)\\a'b,c$d&e.txt",
    )
    assert.equal(validateLocalActionPath('D:\\work\\repo\\', 'win32'), 'D:\\work\\repo')

    // Windows invalid paths: relative, roots, UNC, Win32 devices, reserved names, ADS, control/BiDi, traversal.
    const badWinPaths = [
      '',
      'relative\\file.txt',
      'C:relative.txt',
      '\\rooted\\file.txt',
      '/posix/file.txt',
      'C:\\',
      'C:/',
      'C:\\\\\\',
      '\\\\server\\share\\file.txt',
      '//server/share/file.txt',
      '\\\\?\\C:\\file.txt',
      '\\\\.\\PhysicalDrive0',
      '\\??\\C:\\file.txt',
      'C:\\dir\\..\\secret.txt',
      'C:\\dir\\.\\file.txt',
      'C:\\dir\\\\double.txt',
      'C:\\dir\\file.txt:hiddenstream',
      'C:\\dir\\bad*name.txt',
      'C:\\dir\\bad?name.txt',
      'C:\\dir\\bad"name.txt',
      'C:\\dir\\bad<name.txt',
      'C:\\dir\\bad>name.txt',
      'C:\\dir\\bad|name.txt',
      'C:\\dir\\trailing-space ',
      'C:\\dir\\trailing-dot.',
      'C:\\CON',
      'C:\\dir\\nul.txt',
      'C:\\dir\\PRN.log',
      'C:\\dir\\aux',
      'C:\\dir\\COM1',
      'C:\\dir\\com9.txt',
      'C:\\dir\\LPT1',
      'C:\\dir\\lpt\u00b2.txt',
      'C:\\dir\\nul\0byte.txt',
      'C:\\dir\\line\nbreak.txt',
      'C:\\dir\\tab\tchar.txt',
      'C:\\dir\\bidi\u202etxt.exe',
      `C:\\dir\\${'a'.repeat(5000)}.txt`,
      null,
      123,
    ]
    for (const candidate of badWinPaths) {
      assert.equal(
        validateLocalActionPath(candidate, 'win32'),
        null,
        `Expected win32 to reject ${JSON.stringify(candidate)}`,
      )
    }

    // POSIX (macOS + Linux) valid & invalid paths.
    assert.equal(
      validateLocalActionPath("/Users/alice/测试/a'b$c (1).txt", 'darwin'),
      "/Users/alice/测试/a'b$c (1).txt",
    )
    assert.equal(validateLocalActionPath('/home/alice/project/', 'linux'), '/home/alice/project')

    const badPosixPaths = [
      '',
      'relative/path.txt',
      '/',
      '///',
      '//server/share/file.txt',
      '/tmp/../etc/passwd',
      '/tmp/./file.txt',
      '/tmp//double.txt',
      '/dev',
      '/dev/null',
      '/dev/disk0',
      '/tmp/bad\0null.txt',
      '/tmp/bad\nline.txt',
      '/tmp/bidi\u2066name.txt',
    ]
    for (const candidate of badPosixPaths) {
      assert.equal(
        validateLocalActionPath(candidate, 'darwin'),
        null,
        `Expected darwin to reject ${JSON.stringify(candidate)}`,
      )
      assert.equal(
        validateLocalActionPath(candidate, 'linux'),
        null,
        `Expected linux to reject ${JSON.stringify(candidate)}`,
      )
    }
    assert.equal(validateLocalActionPath('/proc/1/cmdline', 'linux'), null)
    assert.equal(validateLocalActionPath('/sys/class/net', 'linux'), null)
    assert.equal(validateLocalActionPath('/tmp/ok.txt', 'freebsd'), null)
  }

  // 2. Windows trash: trusted powershell.exe, stdin-only path transport, anti-nuke COM guard, no silent success.
  {
    assert(WINDOWS_TRASH_SCRIPT.includes('FOFX_RECYCLEONDELETE'))
    assert(WINDOWS_TRASH_SCRIPT.includes('TSF_DELETE_RECYCLE_IF_POSSIBLE'))
    assert(WINDOWS_TRASH_SCRIPT.includes('PreDeleteItem'))
    assert(WINDOWS_TRASH_SCRIPT.includes('PostDeleteItem'))
    assert(WINDOWS_TRASH_SCRIPT.includes('psiNewlyCreated'))
    assert(WINDOWS_TRASH_SCRIPT.includes('NukeOnDelete'))
    assert(WINDOWS_TRASH_SCRIPT.includes('NoRecycleFiles'))
    assert(WINDOWS_TRASH_SCRIPT.includes('DRIVE_FIXED'))
    assert(WINDOWS_TRASH_SCRIPT.includes('SHQueryRecycleBin64'))

    const seen = []
    const secretWinPath = `C:\\Users\\Alice\\${SECRET_CANARY}\\测试 'file',1.txt`
    const err = await trashLocalPaths(
      [secretWinPath, secretWinPath.toLowerCase(), 'C:/Users/Alice/dir/'],
      {
        platform: 'win32',
        env: { SystemRoot: 'C:\\Windows' },
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async (req) => {
          seen.push(req)
          return { stdout: 'KETTU_TRASH_OK\r\n', stderr: '' }
        },
      },
    )
    assert.equal(err, null)
    assert.equal(seen.length, 1)
    assert.equal(seen[0].command, 'C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe')
    assert.deepEqual(seen[0].args.slice(0, 4), [
      '-NoProfile',
      '-NonInteractive',
      '-STA',
      '-Command',
    ])
    // Path and canary must NEVER appear in command-line args.
    for (const arg of seen[0].args) {
      assert.equal(arg.includes(SECRET_CANARY), false, 'Target path must never appear in argv')
      assert.equal(arg.includes('测试'), false, 'Target path must never appear in argv')
    }
    const decoded = decodeBase64Json(seen[0].stdin)
    assert.deepEqual(decoded, {
      paths: [secretWinPath, 'C:\\Users\\Alice\\dir'],
    })

    // Non-sentinel stdout must never be treated as silent success.
    const emptyOutErr = await trashLocalPaths(['C:\\work\\a.txt'], {
      platform: 'win32',
      env: { SystemRoot: 'C:\\Windows' },
      statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
      runCommand: async () => ({ stdout: '', stderr: '' }),
    })
    assert.equal(emptyOutErr, TRASH_FAILED)

    // Mapped error codes from Recycle Bin guard (both via resolved stdout and non-zero exit error).
    for (const [code, expected] of [
      ['RECYCLE_DISABLED', TRASH_UNAVAILABLE],
      ['UNSUPPORTED_VOLUME', TRASH_UNAVAILABLE],
      ['NOT_RECYCLED', TRASH_UNAVAILABLE],
      ['TOO_LARGE', TRASH_TOO_LARGE],
      ['NOT_FOUND', TRASH_NOT_FOUND],
    ]) {
      let calls = 0
      const mapped = await trashLocalPaths(['C:\\work\\a.txt'], {
        platform: 'win32',
        env: { SystemRoot: 'C:\\Windows' },
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async () => {
          calls++
          const e = new Error(`raw failure ${SECRET_CANARY}`)
          e.stdout = `KETTU_ERR:${code}`
          throw e
        },
      })
      assert.equal(mapped, expected)
      assert.equal(mapped.includes(SECRET_CANARY), false)
      assert.equal(calls, 1, 'Must never fall back to rm/unlink or retry another deleter')
    }

    // Timeout and abort mapping.
    const timeoutErr = await trashLocalPaths(['C:\\work\\a.txt'], {
      platform: 'win32',
      env: { SystemRoot: 'C:\\Windows' },
      statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
      runCommand: async () => {
        const e = new Error(`timed out ${SECRET_CANARY}`)
        e.code = 'ETIMEDOUT'
        throw e
      },
    })
    assert.equal(timeoutErr, TRASH_TIMED_OUT)

    const aborted = new AbortController()
    aborted.abort()
    let ranWhenAborted = false
    assert.equal(
      await trashLocalPaths(['C:\\work\\a.txt'], {
        platform: 'win32',
        signal: aborted.signal,
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async () => {
          ranWhenAborted = true
          return { stdout: 'KETTU_TRASH_OK', stderr: '' }
        },
      }),
      TRASH_UNAVAILABLE,
    )
    assert.equal(ranWhenAborted, false)

    // Missing PowerShell binary fails cleanly without invoking runCommand.
    let ranWhenMissingPs = false
    assert.equal(
      await trashLocalPaths(['C:\\work\\a.txt'], {
        platform: 'win32',
        env: { SystemRoot: 'C:\\Windows' },
        fileExists: async () => false,
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async () => {
          ranWhenMissingPs = true
          return { stdout: 'KETTU_TRASH_OK', stderr: '' }
        },
      }),
      TRASH_UNAVAILABLE,
    )
    assert.equal(ranWhenMissingPs, false)

    // Path exceeding Windows Recycle Bin path limit is refused upfront.
    const tooLongWinPath = `C:\\work\\${'a'.repeat(WINDOWS_TRASH_MAX_PATH_LENGTH)}.txt`
    let ranLongPath = false
    assert.equal(
      await trashLocalPaths([tooLongWinPath], {
        platform: 'win32',
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async () => {
          ranLongPath = true
          return { stdout: 'KETTU_TRASH_OK', stderr: '' }
        },
      }),
      TRASH_UNAVAILABLE,
    )
    assert.equal(ranLongPath, false)

    // Invalid batches, empty batches, oversized batches, missing items never invoke runCommand.
    let invalidCalls = 0
    const noRun = async () => {
      invalidCalls++
      return { stdout: 'KETTU_TRASH_OK', stderr: '' }
    }
    assert.equal(
      await trashLocalPaths([], { platform: 'win32', runCommand: noRun }),
      INVALID_TRASH_PATHS,
    )
    assert.equal(
      await trashLocalPaths('C:\\work\\a.txt', { platform: 'win32', runCommand: noRun }),
      INVALID_TRASH_PATHS,
    )
    assert.equal(
      await trashLocalPaths(
        Array.from({ length: MAX_TRASH_PATHS + 1 }, (_, i) => `C:\\work\\f${i}.txt`),
        { platform: 'win32', runCommand: noRun },
      ),
      INVALID_TRASH_PATHS,
    )
    assert.equal(
      await trashLocalPaths(['C:\\work\\ok.txt', '\\\\server\\share\\x.txt'], {
        platform: 'win32',
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: noRun,
      }),
      INVALID_TRASH_PATHS,
    )
    assert.equal(
      await trashLocalPaths(['C:\\work\\missing.txt'], {
        platform: 'win32',
        statPath: async () => null,
        runCommand: noRun,
      }),
      TRASH_NOT_FOUND,
    )
    assert.equal(invalidCalls, 0)
  }

  // 3. Windows reveal: SHOpenFolderAndSelectItems for files, Shell.Application.Open only for real dirs, no argv leak.
  {
    assert(WINDOWS_REVEAL_SCRIPT.includes('SHOpenFolderAndSelectItems'))
    assert(WINDOWS_REVEAL_SCRIPT.includes('FILE_ATTRIBUTE_REPARSE_POINT'))

    const seen = []
    const secretFile = `C:\\Users\\Alice\\${SECRET_CANARY}\\run.bat`
    const fileOk = await revealLocalPath(secretFile, false, {
      platform: 'win32',
      env: { SystemRoot: 'C:\\Windows' },
      statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
      runCommand: async (req) => {
        seen.push(req)
        return { stdout: 'KETTU_REVEAL_OK', stderr: '' }
      },
    })
    assert.equal(fileOk, true)
    assert.equal(seen.length, 1)
    assert.deepEqual(seen[0].args.slice(0, 4), [
      '-NoProfile',
      '-NonInteractive',
      '-STA',
      '-Command',
    ])
    for (const arg of seen[0].args) {
      assert.equal(arg.includes(SECRET_CANARY), false, 'Reveal path must never appear in argv')
    }
    assert.deepEqual(decodeBase64Json(seen[0].stdin), { path: secretFile, isDirectory: false })

    // Type-confusion protection: isDirectory: true on a file or symlink is refused before spawning helper!
    let confusedCalls = 0
    assert.equal(
      await revealLocalPath(secretFile, true, {
        platform: 'win32',
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async () => {
          confusedCalls++
          return { stdout: 'KETTU_REVEAL_OK', stderr: '' }
        },
      }),
      false,
    )
    assert.equal(
      await revealLocalPath('C:\\work\\link-dir', true, {
        platform: 'win32',
        statPath: async () => ({ isDirectory: true, isSymbolicLink: true }),
        runCommand: async () => {
          confusedCalls++
          return { stdout: 'KETTU_REVEAL_OK', stderr: '' }
        },
      }),
      false,
    )
    assert.equal(
      await revealLocalPath('C:\\work\\missing', false, {
        platform: 'win32',
        statPath: async () => null,
        runCommand: async () => {
          confusedCalls++
          return { stdout: 'KETTU_REVEAL_OK', stderr: '' }
        },
      }),
      false,
    )
    assert.equal(
      await revealLocalPath('C:\\work\\dir', 'true', {
        platform: 'win32',
        statPath: async () => ({ isDirectory: true, isSymbolicLink: false }),
        runCommand: async () => {
          confusedCalls++
          return { stdout: 'KETTU_REVEAL_OK', stderr: '' }
        },
      }),
      false,
    )
    assert.equal(confusedCalls, 0)

    // Real directory reveal succeeds.
    const dirSeen = []
    assert.equal(
      await revealLocalPath('C:\\work\\real-dir\\', true, {
        platform: 'win32',
        env: { SystemRoot: 'C:\\Windows' },
        statPath: async () => ({ isDirectory: true, isSymbolicLink: false }),
        runCommand: async (req) => {
          dirSeen.push(req)
          return { stdout: 'KETTU_REVEAL_OK', stderr: '' }
        },
      }),
      true,
    )
    assert.deepEqual(decodeBase64Json(dirSeen[0].stdin), {
      path: 'C:\\work\\real-dir',
      isDirectory: true,
    })

    // Non-sentinel output or runner error returns false cleanly.
    assert.equal(
      await revealLocalPath('C:\\work\\a.txt', false, {
        platform: 'win32',
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async () => ({ stdout: '', stderr: '' }),
      }),
      false,
    )
    assert.equal(
      await revealLocalPath('C:\\work\\a.txt', false, {
        platform: 'win32',
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async () => {
          throw new Error(`boom ${SECRET_CANARY}`)
        },
      }),
      false,
    )
  }

  // 4. macOS trash & reveal: /usr/bin/osascript JXA via stdin only (no argv path leak).
  {
    const calls = []
    const macFile = `/Users/alice/${SECRET_CANARY}/note '1'.txt`
    assert.equal(
      await trashLocalPaths([macFile], {
        platform: 'darwin',
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async (req) => {
          calls.push(req)
          return { stdout: 'KETTU_TRASH_OK\n', stderr: '' }
        },
      }),
      null,
    )
    assert.equal(calls.length, 1)
    assert.equal(calls[0].command, '/usr/bin/osascript')
    assert.deepEqual(calls[0].args.slice(0, 3), ['-l', 'JavaScript', '-e'])
    for (const arg of calls[0].args) {
      assert.equal(arg.includes(SECRET_CANARY), false)
    }
    assert.deepEqual(JSON.parse(calls[0].stdin), { paths: [macFile] })

    const revealCalls = []
    assert.equal(
      await revealLocalPath(macFile, false, {
        platform: 'darwin',
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async (req) => {
          revealCalls.push(req)
          return { stdout: 'KETTU_REVEAL_OK\n', stderr: '' }
        },
      }),
      true,
    )
    assert.equal(revealCalls[0].command, '/usr/bin/osascript')
    for (const arg of revealCalls[0].args) {
      assert.equal(arg.includes(SECRET_CANARY), false)
    }
    assert.deepEqual(JSON.parse(revealCalls[0].stdin), { path: macFile, isDirectory: false })
  }

  // 5. Linux trash & reveal: trusted /usr/bin/gio and /usr/bin/gdbus FileManager1, headless rejected.
  {
    const gioCalls = []
    assert.equal(
      await trashLocalPaths(['/home/alice/a.txt', '/home/alice/b.txt'], {
        platform: 'linux',
        fileExists: async (p) => p === '/usr/bin/gio',
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async (req) => {
          gioCalls.push(req)
          return { stdout: '', stderr: '' }
        },
      }),
      null,
    )
    assert.equal(gioCalls.length, 2)
    assert.equal(gioCalls[0].command, '/usr/bin/gio')
    assert.deepEqual(gioCalls[0].args, ['trash', '--', '/home/alice/a.txt'])
    assert.deepEqual(gioCalls[1].args, ['trash', '--', '/home/alice/b.txt'])

    // Missing gio fails cleanly without fallback.
    assert.equal(
      await trashLocalPaths(['/home/alice/a.txt'], {
        platform: 'linux',
        fileExists: async () => false,
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async () => {
          throw new Error('should not run')
        },
      }),
      TRASH_UNAVAILABLE,
    )

    // Headless Linux refuses reveal without spawning gdbus.
    let headlessRuns = 0
    assert.equal(
      await revealLocalPath('/home/alice/a.txt', false, {
        platform: 'linux',
        env: {},
        fileExists: async () => true,
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async () => {
          headlessRuns++
          return { stdout: '()\n', stderr: '' }
        },
      }),
      false,
    )
    assert.equal(headlessRuns, 0)

    // Graphical Linux reveal uses FileManager1 ShowItems / ShowFolders with encoded safe file:// URI.
    const gdbusCalls = []
    assert.equal(
      await revealLocalPath("/home/alice/a'b 测试.txt", false, {
        platform: 'linux',
        env: { DBUS_SESSION_BUS_ADDRESS: 'unix:path=/run/user/1000/bus' },
        fileExists: async (p) => p === '/usr/bin/gdbus',
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async (req) => {
          gdbusCalls.push(req)
          return { stdout: '()\n', stderr: '' }
        },
      }),
      true,
    )
    assert.equal(gdbusCalls.length, 1)
    assert.equal(gdbusCalls[0].command, '/usr/bin/gdbus')
    assert.equal(gdbusCalls[0].args[7], 'org.freedesktop.FileManager1.ShowItems')
    assert.equal(gdbusCalls[0].args[8], "['file:///home/alice/a%27b%20%E6%B5%8B%E8%AF%95.txt']")

    assert.equal(
      await revealLocalPath('/home/alice/project', true, {
        platform: 'linux',
        env: { DISPLAY: ':0' },
        fileExists: async (p) => p === '/bin/gdbus',
        statPath: async () => ({ isDirectory: true, isSymbolicLink: false }),
        runCommand: async (req) => {
          gdbusCalls.push(req)
          return { stdout: '()\n', stderr: '' }
        },
      }),
      true,
    )
    assert.equal(gdbusCalls[1].command, '/bin/gdbus')
    assert.equal(gdbusCalls[1].args[7], 'org.freedesktop.FileManager1.ShowFolders')
    assert.equal(gdbusCalls[1].args[8], "['file:///home/alice/project']")
  }

  // 6. openLocalPath: opens verified non-executable files via stdin/trusted binaries and blocks executables/symlinks/dirs.
  {
    assert(WINDOWS_OPEN_SCRIPT.includes('IsRegularFile'))
    assert(WINDOWS_OPEN_SCRIPT.includes('FILE_ATTRIBUTE_REPARSE_POINT'))

    // Blocked executable / script / shortcut extensions never spawn commands.
    for (const blocked of [
      'C:\\work\\run.exe',
      'C:\\work\\script.BAT',
      'C:\\work\\payload.ps1',
      'C:\\work\\link.lnk',
      'C:\\work\\hook.js',
      'C:\\work\\installer.msi',
      '/Users/alice/tool.command',
      '/home/alice/start.sh',
      '/home/alice/app.desktop',
    ]) {
      assert.equal(isSafeOpenableFilePath(blocked), false, `Expected blocked: ${blocked}`)
    }
    for (const allowed of [
      'C:\\work\\spec.pdf',
      'C:\\work\\photo.png',
      'C:\\work\\notes.md',
      'C:\\work\\Makefile',
      '/Users/alice/report.docx',
    ]) {
      assert.equal(isSafeOpenableFilePath(allowed), true, `Expected allowed: ${allowed}`)
    }

    let blockedRuns = 0
    const noOpenRun = async () => {
      blockedRuns++
      return { stdout: 'KETTU_OPEN_OK', stderr: '' }
    }
    assert.equal(
      await openLocalPath('C:\\work\\run.bat', {
        platform: 'win32',
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: noOpenRun,
      }),
      false,
    )
    assert.equal(
      await openLocalPath('C:\\work\\folder', {
        platform: 'win32',
        statPath: async () => ({ isDirectory: true, isSymbolicLink: false }),
        runCommand: noOpenRun,
      }),
      false,
    )
    assert.equal(
      await openLocalPath('C:\\work\\link.pdf', {
        platform: 'win32',
        statPath: async () => ({ isDirectory: false, isSymbolicLink: true }),
        runCommand: noOpenRun,
      }),
      false,
    )
    assert.equal(
      await openLocalPath('C:\\work\\missing.pdf', {
        platform: 'win32',
        statPath: async () => null,
        runCommand: noOpenRun,
      }),
      false,
    )
    assert.equal(blockedRuns, 0)

    // Windows open: stdin-only Base64 JSON, no path in argv.
    const winOpenCalls = []
    const winPdf = `C:\\Users\\Alice\\${SECRET_CANARY}\\设计稿.pdf`
    assert.equal(
      await openLocalPath(winPdf, {
        platform: 'win32',
        env: { SystemRoot: 'C:\\Windows' },
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async (req) => {
          winOpenCalls.push(req)
          return { stdout: 'KETTU_OPEN_OK', stderr: '' }
        },
      }),
      true,
    )
    assert.equal(winOpenCalls.length, 1)
    for (const arg of winOpenCalls[0].args) {
      assert.equal(arg.includes(SECRET_CANARY), false)
    }
    assert.deepEqual(decodeBase64Json(winOpenCalls[0].stdin), { path: winPdf })

    // macOS open: osascript JXA via stdin only.
    const macOpenCalls = []
    const macDoc = `/Users/alice/${SECRET_CANARY}/spec.pdf`
    assert.equal(
      await openLocalPath(macDoc, {
        platform: 'darwin',
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async (req) => {
          macOpenCalls.push(req)
          return { stdout: 'KETTU_OPEN_OK\n', stderr: '' }
        },
      }),
      true,
    )
    assert.equal(macOpenCalls[0].command, '/usr/bin/osascript')
    for (const arg of macOpenCalls[0].args) {
      assert.equal(arg.includes(SECRET_CANARY), false)
    }
    assert.deepEqual(JSON.parse(macOpenCalls[0].stdin), { path: macDoc })

    // Linux open: rejects headless, uses gio open or xdg-open with graphical session.
    assert.equal(
      await openLocalPath('/home/alice/spec.pdf', {
        platform: 'linux',
        env: {},
        fileExists: async () => true,
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: noOpenRun,
      }),
      false,
    )
    assert.equal(blockedRuns, 0)

    const linuxOpenCalls = []
    assert.equal(
      await openLocalPath('/home/alice/spec.pdf', {
        platform: 'linux',
        env: { WAYLAND_DISPLAY: 'wayland-0' },
        fileExists: async (p) => p === '/usr/bin/gio',
        statPath: async () => ({ isDirectory: false, isSymbolicLink: false }),
        runCommand: async (req) => {
          linuxOpenCalls.push(req)
          return { stdout: '', stderr: '' }
        },
      }),
      true,
    )
    assert.equal(linuxOpenCalls[0].command, '/usr/bin/gio')
    assert.deepEqual(linuxOpenCalls[0].args, ['open', '--', '/home/alice/spec.pdf'])
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-live-file-actions-'))
  try {
    const entry = path.join(dir, 'entry.ts')
    await writeFile(
      entry,
      `export * from ${JSON.stringify(path.join(import.meta.dirname, 'live-file-actions.ts'))}\n`,
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLiveFileActions(module)
    console.log('Live file actions checks passed.')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
