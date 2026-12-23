import { mkdir, mkdtemp, realpath, rm, symlink, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import { realpathWithMissingTail, realpathWithMissingTailSync } from './canonical-path'

const dirs: string[] = []

afterEach(async () => {
  await Promise.all(
    dirs
      .splice(0)
      .map((dir) => rm(dir, { recursive: true, force: true, maxRetries: 6, retryDelay: 25 })),
  )
})

async function makeWorkspace() {
  const root = await realpath(await mkdtemp(path.join(os.tmpdir(), 'kettu-canonical-path-')))
  dirs.push(root)
  const project = path.join(root, 'project')
  const outside = path.join(root, 'outside')
  const outsideSub = path.join(outside, 'sub')
  await Promise.all([
    mkdir(path.join(project, 'src'), { recursive: true }),
    mkdir(path.join(project, 'nested'), { recursive: true }),
    mkdir(path.join(project, '.git'), { recursive: true }),
    mkdir(outsideSub, { recursive: true }),
  ])
  await Promise.all([
    writeFile(path.join(project, 'src', 'app.ts'), 'export const ok = true\n'),
    writeFile(path.join(project, '.git', 'config'), '[core]\n'),
    writeFile(path.join(outside, 'secret.txt'), 'top-secret\n'),
    writeFile(path.join(outsideSub, 'nested.txt'), 'nested-secret\n'),
  ])
  return { root, project, outside, outsideSub }
}

describe('realpathWithMissingTail & realpathWithMissingTailSync', () => {
  it('canonicalizes project directory paths, trailing separators, symlinked roots, and missing tails', async () => {
    const { root, project } = await makeWorkspace()
    const projectLink = path.join(root, 'project-link')
    await symlink(project, projectLink)

    const withTrailing = `${project}${path.sep}`
    expect(await realpathWithMissingTail(withTrailing)).toBe(project)
    expect(realpathWithMissingTailSync(withTrailing)).toBe(project)

    const linkedNewFile = path.join(projectLink, 'src', 'future', 'new.ts')
    const expectedNewFile = path.join(project, 'src', 'future', 'new.ts')
    expect(await realpathWithMissingTail(linkedNewFile)).toBe(expectedNewFile)
    expect(realpathWithMissingTailSync(linkedNewFile)).toBe(expectedNewFile)

    if (process.platform === 'win32') {
      const forwardSlashes = `${project.replace(/\\/g, '/')}/src/app.ts`
      const expectedApp = path.join(project, 'src', 'app.ts')
      expect(await realpathWithMissingTail(forwardSlashes, 'win32')).toBe(expectedApp)
      expect(realpathWithMissingTailSync(forwardSlashes, 'win32')).toBe(expectedApp)

      const extended = `\\\\?\\${project}\\src\\new.ts`
      expect(await realpathWithMissingTail(extended, 'win32')).toBe(
        path.join(project, 'src', 'new.ts'),
      )
      expect(realpathWithMissingTailSync(extended, 'win32')).toBe(
        path.join(project, 'src', 'new.ts'),
      )
    }
  })

  it('resolves symlinks before applying .. segments so symlink/.. escapes are never collapsed lexically', async () => {
    const { project, outside, outsideSub } = await makeWorkspace()
    await symlink(outsideSub, path.join(project, 'dirlink'))
    await symlink(outsideSub, path.join(project, 'nested', 'deep-link'))

    const existingViaDotDot = `${project}${path.sep}dirlink${path.sep}..${path.sep}secret.txt`
    const missingViaDotDot = `${project}${path.sep}dirlink${path.sep}..${path.sep}created.txt`
    const dirViaDotDot = `${project}${path.sep}dirlink${path.sep}..`
    const chainedViaDotDot = `${project}${path.sep}nested${path.sep}deep-link${path.sep}..${path.sep}secret.txt`
    const interleavedViaDotDot = `${project}${path.sep}src${path.sep}..${path.sep}dirlink${path.sep}..${path.sep}created.txt`
    const missingUnderLinkDotDot = `${project}${path.sep}dirlink${path.sep}missing${path.sep}..${path.sep}next.txt`
    const missingNormalDirDotDot = `${project}${path.sep}missing-dir${path.sep}..${path.sep}src${path.sep}app.ts`

    expect(await realpathWithMissingTail(existingViaDotDot)).toBe(path.join(outside, 'secret.txt'))
    expect(realpathWithMissingTailSync(existingViaDotDot)).toBe(path.join(outside, 'secret.txt'))

    expect(await realpathWithMissingTail(missingViaDotDot)).toBe(path.join(outside, 'created.txt'))
    expect(realpathWithMissingTailSync(missingViaDotDot)).toBe(path.join(outside, 'created.txt'))

    expect(await realpathWithMissingTail(dirViaDotDot)).toBe(outside)
    expect(realpathWithMissingTailSync(dirViaDotDot)).toBe(outside)

    expect(await realpathWithMissingTail(chainedViaDotDot)).toBe(path.join(outside, 'secret.txt'))
    expect(realpathWithMissingTailSync(chainedViaDotDot)).toBe(path.join(outside, 'secret.txt'))

    expect(await realpathWithMissingTail(interleavedViaDotDot)).toBe(
      path.join(outside, 'created.txt'),
    )
    expect(realpathWithMissingTailSync(interleavedViaDotDot)).toBe(
      path.join(outside, 'created.txt'),
    )

    expect(await realpathWithMissingTail(missingUnderLinkDotDot)).toBe(
      path.join(outsideSub, 'next.txt'),
    )
    expect(realpathWithMissingTailSync(missingUnderLinkDotDot)).toBe(
      path.join(outsideSub, 'next.txt'),
    )

    expect(await realpathWithMissingTail(missingNormalDirDotDot)).toBe(
      path.join(project, 'src', 'app.ts'),
    )
    expect(realpathWithMissingTailSync(missingNormalDirDotDot)).toBe(
      path.join(project, 'src', 'app.ts'),
    )

    if (process.platform === 'win32') {
      const junction = path.join(project, 'dir-junction')
      await symlink(outsideSub, junction, 'junction')
      const viaJunction = `${junction}\\..\\escaped-junction.txt`
      expect(await realpathWithMissingTail(viaJunction, 'win32')).toBe(
        path.join(outside, 'escaped-junction.txt'),
      )
      expect(realpathWithMissingTailSync(viaJunction, 'win32')).toBe(
        path.join(outside, 'escaped-junction.txt'),
      )

      const forwardSlashDotDot = `${project.replace(/\\/g, '/')}/dirlink/../created.txt`
      expect(await realpathWithMissingTail(forwardSlashDotDot, 'win32')).toBe(
        path.join(outside, 'created.txt'),
      )
      expect(realpathWithMissingTailSync(forwardSlashDotDot, 'win32')).toBe(
        path.join(outside, 'created.txt'),
      )
    }
  })

  it('fails closed on dangling symlinks, symlink loops, invalid inputs, and unqualified sync paths', async () => {
    const { project, outside } = await makeWorkspace()
    await symlink(path.join(outside, 'missing-target'), path.join(project, 'dangling-link'))
    await symlink(path.join(project, 'loop-b'), path.join(project, 'loop-a'))
    await symlink(path.join(project, 'loop-a'), path.join(project, 'loop-b'))

    for (const bad of [
      '',
      'a\0b',
      path.join(project, 'dangling-link'),
      `${project}${path.sep}dangling-link${path.sep}..${path.sep}src${path.sep}app.ts`,
      `${project}${path.sep}dangling-link${path.sep}child${path.sep}..${path.sep}app.ts`,
      path.join(project, 'loop-a'),
      `${project}${path.sep}loop-a${path.sep}..${path.sep}src${path.sep}app.ts`,
    ]) {
      expect(await realpathWithMissingTail(bad), `async ${bad}`).toBeNull()
      expect(realpathWithMissingTailSync(bad), `sync ${bad}`).toBeNull()
    }

    expect(realpathWithMissingTailSync('relative/path.ts')).toBeNull()
    if (process.platform === 'win32') {
      expect(realpathWithMissingTailSync('\\drive-relative\\app.ts', 'win32')).toBeNull()
      expect(realpathWithMissingTailSync('/drive-relative/app.ts', 'win32')).toBeNull()
      expect(realpathWithMissingTailSync('\\\\', 'win32')).toBeNull()
      expect(await realpathWithMissingTail('\\\\', 'win32')).toBeNull()
    }
  })

  it('resolves relative paths against process.cwd() in async mode and handles foreign OS targets lexically', async () => {
    const realCwd = await realpath(process.cwd())
    expect(await realpathWithMissingTail('package.json')).toBe(path.join(realCwd, 'package.json'))

    if (process.platform === 'win32') {
      expect(await realpathWithMissingTail('/work/app/src/../file.ts', 'darwin')).toBe(
        '/work/app/file.ts',
      )
      expect(realpathWithMissingTailSync('/work/app/src/../file.ts', 'darwin')).toBe(
        '/work/app/file.ts',
      )
    } else {
      expect(await realpathWithMissingTail('C:\\work\\app\\src\\..\\file.ts', 'win32')).toBe(
        'C:\\work\\app\\file.ts',
      )
      expect(realpathWithMissingTailSync('C:\\work\\app\\src\\..\\file.ts', 'win32')).toBe(
        'C:\\work\\app\\file.ts',
      )
    }
  })
})
