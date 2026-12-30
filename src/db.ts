import { DatabaseSync, type SQLInputValue, type StatementSync } from 'node:sqlite';

/** SQLite with cached statements and one-level transactions. */
export class Db {
  #raw: DatabaseSync;
  #statements = new Map<string, StatementSync>();
  #inTx = false;

  constructor(file: string, schema: string) {
    this.#raw = new DatabaseSync(file);
    this.#raw.exec(
      'PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;',
    );
    this.#raw.exec(schema);
  }

  #prepare(sql: string): StatementSync {
    let statement = this.#statements.get(sql);
    if (!statement) this.#statements.set(sql, (statement = this.#raw.prepare(sql)));
    return statement;
  }

  all<T>(sql: string, ...params: SQLInputValue[]): T[] {
    return this.#prepare(sql).all(...params) as T[];
  }

  get<T>(sql: string, ...params: SQLInputValue[]): T | undefined {
    return this.#prepare(sql).get(...params) as T | undefined;
  }

  /** Runs a write. Returns the new row id and the number of rows changed. */
  run(sql: string, ...params: SQLInputValue[]): { id: number; changes: number } {
    const result = this.#prepare(sql).run(...params);
    return { id: Number(result.lastInsertRowid), changes: Number(result.changes) };
  }

  /** All or nothing. A nested call joins the outer transaction. */
  tx<T>(fn: () => T): T {
    if (this.#inTx) return fn();
    this.#raw.exec('BEGIN IMMEDIATE');
    this.#inTx = true;
    try {
      const result = fn();
      this.#raw.exec('COMMIT');
      return result;
    } catch (error) {
      try {
        this.#raw.exec('ROLLBACK');
      } catch {
        // SQLite already rolled back.
      }
      throw error;
    } finally {
      this.#inTx = false;
    }
  }

  close() {
    this.#raw.close();
  }
}
