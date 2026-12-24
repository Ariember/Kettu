import { describe, expect, it } from 'vitest'
import type { Workbook } from '@shared/artifact-sheet'
import { readXlsxParts } from '@shared/xlsx-read'
import { openZipBuffer, readZipEntry, type NativeZipEntry } from '../../native-zip'
import { xlsxDrawings } from '../office-summary'
import { workbookXlsx, xlsxWorkbook } from './xlsx'
import { addXlsxParts } from './xlsx-parts'

describe('addXlsxParts', () => {
  it('writes filter criteria and charts via native ZIP and round-trips through xlsx readers', async () => {
    const book: Workbook = {
      title: 'Quarterly Sales',
      sheets: [
        {
          name: 'Q4',
          cells: {
            A1: 'Region',
            B1: 'Revenue',
            C1: 'Target',
            A2: 'North',
            B2: 120,
            C2: 100,
            A3: 'South',
            B3: 90,
            C3: 110,
          },
          filter: {
            range: 'A1:C3',
            columns: {
              A: { values: ['North'] },
            },
          },
          charts: [
            {
              type: 'column',
              data: 'A1:C3',
              title: 'Revenue vs Target',
              at: 'E2',
            },
          ],
        },
      ],
    }

    const bytes = await workbookXlsx('Quarterly Sales', book)
    expect(bytes).toBeInstanceOf(Uint8Array)

    // Verify all parts and CRC-32 integrity with the native ZIP reader.
    const reader = await openZipBuffer(Buffer.from(bytes))
    try {
      const entries: NativeZipEntry[] = []
      for (let offset = 0; ;) {
        const page = reader.entries(offset)
        if (page.length === 0) break
        entries.push(...page)
        offset += page.length
      }
      const names = new Set(entries.map((entry) => entry.path))
      expect(names.has('[Content_Types].xml')).toBe(true)
      expect(names.has('xl/drawings/drawing1.xml')).toBe(true)
      expect(names.has('xl/charts/chart1.xml')).toBe(true)
      const typesEntry = entries.find((entry) => entry.path === '[Content_Types].xml')!
      const typesXml = (await readZipEntry(reader, typesEntry, 1024 * 1024)).toString('utf8')
      expect(typesXml).toContain('/xl/drawings/drawing1.xml')
      expect(typesXml).toContain('/xl/charts/chart1.xml')
    } finally {
      await reader.close()
    }

    // Verify office-summary and shared xlsx-read + ExcelJS round-trip.
    expect(await xlsxDrawings(bytes)).toEqual({ charts: 1, pictures: 0 })

    const sheetMap = new Map([[book.sheets[0]!.name, book.sheets[0]!]])
    const readBackParts = await readXlsxParts(bytes, sheetMap)
    expect(readBackParts.get('Q4')?.filter).toEqual({
      range: 'A1:C3',
      columns: { A: { values: ['North'] } },
    })
    expect(readBackParts.get('Q4')?.charts).toHaveLength(1)
    expect(readBackParts.get('Q4')?.charts?.[0]?.title).toBe('Revenue vs Target')

    const roundTripped = await xlsxWorkbook(bytes)
    expect(roundTripped.book.sheets[0]?.filter).toEqual({
      range: 'A1:C3',
      columns: { A: { values: ['North'] } },
    })
    expect(roundTripped.book.sheets[0]?.charts).toHaveLength(1)
  })

  it('rejects corrupt archives when parts need to be added', async () => {
    const book: Workbook = {
      sheets: [
        {
          name: 'Sheet1',
          cells: { A1: 'Item', B1: 'Count', A2: 'A', B2: 1 },
          filter: { range: 'A1:B2' },
        },
      ],
    }

    await expect(addXlsxParts(new Uint8Array([1, 2, 3, 4]), book)).rejects.toThrow()
  })
})
