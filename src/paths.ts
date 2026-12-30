import { fail } from './errors.ts';

// Zero-width and direction marks that some filesystems drop, which would let ".g<ZWNJ>it" become ".git".
const INVISIBLE = /[\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff]/g;
const RESERVED = new Set(['.git', '.knujia', 'git~1']);

/** Two names with the same key are one file on macOS and Windows. */
export const foldName = (name: string) => name.normalize('NFC').toLowerCase();

export function isReservedName(name: string): boolean {
  return RESERVED.has(foldName(name.replace(INVISIBLE, '')).replace(/[. ]+$/, ''));
}

/** Why a path can't be stored, or null if it is fine. Both the hub and the client check this. */
export function pathProblem(path: unknown): string | null {
  if (typeof path !== 'string' || path === '') return 'is empty';
  if (path.length > 1024) return 'is longer than 1024 characters';
  if (/[\u0000-\u001f\u007f\\]/.test(path)) return 'contains a control character or backslash';
  for (const part of path.split('/')) {
    if (part === '') return 'has an empty part (leading, trailing or double slash)';
    if (part === '.' || part === '..') return 'contains "." or ".."';
    if (isReservedName(part)) return `contains the reserved name "${part}"`;
  }
  return null;
}

export function checkPath(path: unknown): string {
  const problem = pathProblem(path);
  if (problem) fail('bad_path', `Path ${JSON.stringify(path)} ${problem}.`);
  return path as string;
}

/** Turns an agent's pattern into its stored form: root-relative, no "./" or trailing slash. */
export function cleanPattern(pattern: string): string {
  const clean = pattern.trim().replace(/^(\.?\/)+/, '').replace(/\/+$/, '') || '**';
  if (clean.length > 512 || clean.split('/').includes('..')) {
    fail('bad_pattern', `"${pattern.slice(0, 80)}" is not a usable path pattern.`, {
      next: ['Use paths from the repo root, such as src/auth or src/**/*.ts.'],
    });
  }
  return clean;
}

/** Expands {a,b} groups. Stops at 64 results so a pattern can't blow up. */
function expandBraces(pattern: string): string[] {
  let todo = [pattern];
  for (;;) {
    let expanded = false;
    const next: string[] = [];
    for (const p of todo) {
      const m = /\{([^{}]*,[^{}]*)\}/.exec(p);
      if (!m) next.push(p);
      else {
        expanded = true;
        for (const option of m[1]!.split(',')) {
          next.push(p.slice(0, m.index) + option + p.slice(m.index + m[0].length));
        }
      }
    }
    if (!expanded || next.length > 64) return expanded ? todo : next;
    todo = next;
  }
}

const never = () => false;

/**
 * Whether some sequence matches both p and q. `manyP` and `manyQ` say which items stand for
 * "any number of items"; `one` says whether two single items agree.
 */
function meets<T>(
  p: ArrayLike<T>, q: ArrayLike<T>,
  manyP: (x: T) => boolean, manyQ: (x: T) => boolean, one: (x: T, y: T) => boolean,
): boolean {
  const memo = new Map<number, boolean>();
  const meet = (i: number, j: number): boolean => {
    if (i === p.length && j === q.length) return true;
    const key = i * (q.length + 1) + j;
    const known = memo.get(key);
    if (known !== undefined) return known;
    let result = false;
    if (i < p.length && manyP(p[i]!)) result = meet(i + 1, j) || (j < q.length && meet(i, j + 1));
    else if (j < q.length && manyQ(q[j]!)) result = meet(i, j + 1) || (i < p.length && meet(i + 1, j));
    else if (i < p.length && j < q.length) result = one(p[i]!, q[j]!) && meet(i + 1, j + 1);
    memo.set(key, result);
    return result;
  };
  return meet(0, 0);
}

const isStar = (c: string) => c === '*';
const isGlobstar = (part: string) => part === '**';

/** Splits a pattern into parts. It also covers everything below what it names. */
const patternParts = (pattern: string) => expandBraces(pattern).map((p) => [...p.split('/'), '**']);

const nameMatches = (pattern: string, name: string) =>
  meets(pattern, name, isStar, never, (x, y) => x === y || x === '?');

const namePatternsMeet = (p: string, q: string) =>
  meets(p, q, isStar, isStar, (x, y) => x === y || x === '?' || y === '?');

/** Whether a pattern covers a path. A pattern that names a directory covers everything in it. */
export function covers(pattern: string, path: string): boolean {
  const parts = path.split('/');
  return patternParts(pattern).some((p) => meets(p, parts, isGlobstar, never, nameMatches));
}

/** Whether two patterns can cover the same path. */
export function overlaps(a: string, b: string): boolean {
  const qs = patternParts(b);
  return patternParts(a).some((p) => qs.some((q) => meets(p, q, isGlobstar, isGlobstar, namePatternsMeet)));
}
