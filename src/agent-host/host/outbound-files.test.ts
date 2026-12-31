import { describe, expect, it } from 'vitest'
import { OutboundFiles, type OutboundFile } from './outbound-files'

const sample: OutboundFile = {
  name: 'chart.png',
  mimeType: 'image/png',
  kind: 'image',
  bytes: new Uint8Array([137, 80, 78, 71, 0, 255]),
}

describe('OutboundFiles', () => {
  it('lends scoped handles to one owner and revokes them after settlement', async () => {
    const files = new OutboundFiles()
    let lentHandle = ''

    await files.lend('owner-a', [sample], async (refs) => {
      expect(refs).toHaveLength(1)
      const [ref] = refs
      expect(ref).toMatchObject({
        name: 'chart.png',
        size: 6,
        mimeType: 'image/png',
        kind: 'image',
      })
      lentHandle = ref!.handle
      expect(files.read('owner-a', lentHandle)).toEqual(sample)
      expect(files.read('owner-b', lentHandle)).toBeNull()
    })

    expect(files.read('owner-a', lentHandle)).toBeNull()
  })

  it('revokes handles even when the callback throws', async () => {
    const files = new OutboundFiles()
    let lentHandle = ''

    await expect(
      files.lend('owner-a', [sample], async ([ref]) => {
        lentHandle = ref!.handle
        expect(files.read('owner-a', lentHandle)).toEqual(sample)
        throw new Error('send failed')
      }),
    ).rejects.toThrow('send failed')

    expect(files.read('owner-a', lentHandle)).toBeNull()
  })
})
