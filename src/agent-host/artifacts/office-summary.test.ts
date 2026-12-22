import { rawZip } from '../zip-fixtures'
import { describe, expect, it } from 'vitest'
import { writeZipBuffer } from '../native-zip-write'
import { docxLeftOut, xlsxDrawings } from './office-summary'

describe('office-summary native ZIP inspection', () => {
  it('inspects docx headers, comments, and tracked changes without writing temp files', async () => {
    const docx = await writeZipBuffer([
      {
        path: 'word/document.xml',
        data: '<w:document><w:body><w:p><w:ins><w:r><w:t>New</w:t></w:r></w:ins></w:p></w:body></w:document>',
      },
      {
        path: 'word/comments.xml',
        data: '<w:comments><w:comment w:id="0"/><w:comment w:id="1"/></w:comments>',
      },
      { path: 'word/header1.xml', data: '<w:hdr/>' },
    ])

    expect(await docxLeftOut(docx)).toEqual({
      headers: true,
      comments: 2,
      changes: true,
    })

    const plainDocx = await writeZipBuffer([
      { path: 'word/document.xml', data: '<w:document><w:body/></w:document>' },
    ])
    expect(await docxLeftOut(plainDocx)).toEqual({
      headers: false,
      comments: 0,
      changes: false,
    })
  })

  it('counts xlsx charts and pictures once per drawing path and ignores duplicate entries', async () => {
    const raw = rawZip([
      {
        name: 'xl/drawings/drawing1.xml',
        data: Buffer.from('<xdr:wsDr><c:chart/><c:chart/></xdr:wsDr>', 'utf8'),
      },
      // Duplicate drawing1 overrides earlier entry instead of double-counting.
      {
        name: 'xl/drawings/drawing1.xml',
        data: Buffer.from('<xdr:wsDr><c:chart/><xdr:pic/></xdr:wsDr>', 'utf8'),
      },
      {
        name: 'xl/drawings/drawing2.xml',
        data: Buffer.from('<xdr:wsDr><xdr:pic/><xdr:pic/></xdr:wsDr>', 'utf8'),
      },
    ])

    expect(await xlsxDrawings(raw)).toEqual({ charts: 1, pictures: 3 })
  })

  it('rejects oversized declared XML entries to prevent decompression bombs', async () => {
    const oversizedBytes = 200 * 1024 * 1024
    const bombDocx = rawZip([
      {
        name: 'word/document.xml',
        data: Buffer.from('<w:document/>', 'utf8'),
        size: oversizedBytes,
      },
    ])
    await expect(docxLeftOut(bombDocx)).rejects.toThrow()

    const bombXlsx = rawZip([
      {
        name: 'xl/drawings/drawing1.xml',
        data: Buffer.from('<xdr:wsDr/>', 'utf8'),
        size: oversizedBytes,
      },
    ])
    await expect(xlsxDrawings(bombXlsx)).rejects.toThrow()
  })
})
