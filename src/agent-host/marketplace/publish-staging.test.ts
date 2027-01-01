import { access, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { gzipSync } from 'node:zlib'
import JSZip from 'jszip'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { checkFolder } from './publish-check'
import { PublishStaging } from './publish-staging'
import { readTarball } from './tarball'
import { tarball } from '../testing/tarball'

const APP = '0.3.0'

const VALID_SKILL_MD =
  '---\nname: sample-skill\ndescription: A sample skill for multi-package discovery.\n---\n\n# Sample\n'

let base: string
let staging: PublishStaging
let nowMs: number

beforeEach(async () => {
  base = await mkdtemp(path.join(os.tmpdir(), 'kettu-staging-test-'))
  nowMs = 1_700_000_000_000
  staging = new PublishStaging({
    baseDir: path.join(base, 'staging'),
    ttlMs: 10_000,
    now: () => nowMs,
  })
})

afterEach(async () => {
  await staging.disposeAll()
  await rm(base, { recursive: true, force: true })
})

async function exists(target: string): Promise<boolean> {
  try {
    await access(target)
    return true
  } catch {
    return false
  }
}

describe('PublishStaging', () => {
  it('stages a GitHub skill snapshot, checks cleanly, and cleans up on discard', async () => {
    const gz = gzipSync(
      tarball([
        { name: 'repo-main/README.md', data: '# Skill repo\n' },
        { name: 'repo-main/skills/sample/SKILL.md', data: VALID_SKILL_MD },
      ]),
    )
    const parsed = await readTarball(gz, { unpackedBytes: 10 * 1024 * 1024 })
    const dir = await staging.stageTarballFolder(parsed, 'skills/sample')

    expect(staging.isStagedPath(dir)).toBe(true)
    const checked = await checkFolder(dir, APP)
    expect(checked.problems).toEqual([])
    expect(checked.kind).toBe('skill')

    expect(await staging.discard(dir)).toBe(true)
    expect(staging.isStagedPath(dir)).toBe(false)
    expect(await exists(dir)).toBe(false)
  })

  it('rejects path escape in subpath and never deletes arbitrary paths outside staging', async () => {
    const gz = gzipSync(tarball([{ name: 'repo-main/SKILL.md', data: VALID_SKILL_MD }]))
    const parsed = await readTarball(gz, { unpackedBytes: 10 * 1024 * 1024 })
    await expect(staging.stageTarballFolder(parsed, '../outside')).rejects.toThrow(/Unsafe/)

    const outside = path.join(base, 'user-files')
    await mkdir(outside, { recursive: true })
    await writeFile(path.join(outside, 'keep.txt'), 'important')
    expect(staging.isStagedPath(outside)).toBe(false)
    expect(await staging.discard(outside)).toBe(false)
    expect(await exists(path.join(outside, 'keep.txt'))).toBe(true)
  })

  it('stages a wrapped .zip archive safely, rejects zip bombs/traversal, and expires old staging dirs', async () => {
    const zip = new JSZip()
    zip.file('sample-skill/SKILL.md', VALID_SKILL_MD)
    const buf = await zip.generateAsync({ type: 'nodebuffer' })
    const dir = await staging.stageZipBuffer(buf)
    const checked = await checkFolder(dir, APP)
    expect(checked.problems).toEqual([])
    expect(checked.kind).toBe('skill')

    // Exceeding byte limit fails cleanly.
    const bigZip = new JSZip()
    bigZip.file('a.txt', 'x'.repeat(2048))
    const bigBuf = await bigZip.generateAsync({ type: 'nodebuffer' })
    await expect(staging.stageZipBuffer(bigBuf, { maxBytes: 512 })).rejects.toThrow(/exceeds/)

    // TTL expiration sweeps the earlier staged directory.
    nowMs += 20_000
    await staging.sweepExpired()
    expect(await exists(dir)).toBe(false)
  })

  it('tracks multi-package .zip candidates inside staging and removes the full staging root on discard', async () => {
    const makeMultiZip = async () => {
      const zip = new JSZip()
      zip.file('skills/sample/SKILL.md', VALID_SKILL_MD)
      zip.file('skills/other/SKILL.md', VALID_SKILL_MD.replace('sample', 'other'))
      return zip.generateAsync({ type: 'nodebuffer' })
    }

    const dir = await staging.stageZipBuffer(await makeMultiZip())
    const checked = await checkFolder(dir, APP)
    expect(checked.kind).toBeNull()
    expect(checked.problems).toEqual([])
    expect(checked.candidates.map((c) => [c.kind, c.subpath])).toEqual([
      ['skill', 'other'],
      ['skill', 'sample'],
    ])

    for (const candidate of checked.candidates) {
      expect(candidate.path).toBeTruthy()
      expect(staging.isStagedPath(candidate.path!)).toBe(true)
      const subChecked = await checkFolder(candidate.path!, APP)
      expect(subChecked.problems).toEqual([])
      expect(subChecked.kind).toBe(candidate.kind)
    }

    // Discarding the top-level staging root removes all unpacked subpackages.
    expect(await staging.discard(dir)).toBe(true)
    expect(staging.isStagedPath(dir)).toBe(false)
    expect(staging.isStagedPath(checked.candidates[0]!.path!)).toBe(false)
    expect(await exists(dir)).toBe(false)

    // Discarding via a candidate subpath also removes the entire top-level staging root.
    const dir2 = await staging.stageZipBuffer(await makeMultiZip())
    const checked2 = await checkFolder(dir2, APP)
    const subPath = checked2.candidates[0]!.path!
    expect(staging.isStagedPath(subPath)).toBe(true)
    expect(await staging.discard(subPath)).toBe(true)
    expect(staging.isStagedPath(dir2)).toBe(false)
    expect(await exists(dir2)).toBe(false)
  })
})

describe('checkFolder enhancements', () => {
  it('discovers multi-package local subpackages as publish candidates', async () => {
    const multiRoot = path.join(base, 'multi')
    await mkdir(path.join(multiRoot, 'skills', 'sample'), { recursive: true })
    await mkdir(path.join(multiRoot, 'skills', 'other'), { recursive: true })
    await writeFile(path.join(multiRoot, 'skills', 'sample', 'SKILL.md'), VALID_SKILL_MD)
    await writeFile(
      path.join(multiRoot, 'skills', 'other', 'SKILL.md'),
      VALID_SKILL_MD.replace('sample', 'other'),
    )

    const multi = await checkFolder(multiRoot, APP)
    expect(multi.kind).toBeNull()
    expect(multi.problems).toEqual([])
    expect(multi.candidates.map((c) => [c.kind, c.subpath])).toEqual([
      ['skill', 'skills/other'],
      ['skill', 'skills/sample'],
    ])
  })
})
