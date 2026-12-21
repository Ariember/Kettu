import type { SqliteDatabase } from './native-sqlite'

/**
 * Runs `run` in one transaction, rolled back when it throws.
 */
export function transaction<T>(db: Pick<SqliteDatabase, 'exec'>, run: () => T): T {
  db.exec('BEGIN')
  try {
    const result = run()
    db.exec('COMMIT')
    return result
  } catch (error) {
    try {
      db.exec('ROLLBACK')
    } catch {
      // SQLite ends the transaction itself after some errors, such as a full disk; the first error matters.
    }
    throw error
  }
}
