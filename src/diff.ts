/** A run of lines that is the same in both files. */
export type Block = { a: number; b: number; len: number };

/** A changed range: lines [a0, a1) of the old file became lines [b0, b1) of the new one. */
export type Hunk = { a0: number; a1: number; b0: number; b1: number };

/** Splits text into lines that keep their terminators, so `join('')` gives the text back. */
export function splitLines(text: string): string[] {
  const lines: string[] = [];
  for (let i = 0; i < text.length; ) {
    const end = text.indexOf('\n', i);
    const next = end < 0 ? text.length : end + 1;
    lines.push(text.slice(i, next));
    i = next;
  }
  return lines;
}

/** Past this many edits Myers gives up, and the range counts as fully replaced. */
const MAX_EDITS = 1500;

/**
 * Lines common to both files, in order. Patience diff: lines that are unique on both sides
 * anchor the match, which keeps functions whole. Myers handles the ranges with no anchor.
 */
export function matchBlocks(a: readonly string[], b: readonly string[]): Block[] {
  const ids = new Map<string, number>();
  const encode = (lines: readonly string[]) =>
    Int32Array.from(lines, (line) => {
      let id = ids.get(line);
      if (id === undefined) ids.set(line, (id = ids.size));
      return id;
    });
  const A = encode(a);
  const B = encode(b);
  const blocks: Block[] = [];
  const push = (ai: number, bi: number, len: number) => {
    if (len === 0) return;
    const last = blocks.at(-1);
    if (last && last.a + last.len === ai && last.b + last.len === bi) last.len += len;
    else blocks.push({ a: ai, b: bi, len });
  };

  const walk = (a0: number, a1: number, b0: number, b1: number) => {
    let prefix = 0;
    while (a0 + prefix < a1 && b0 + prefix < b1 && A[a0 + prefix] === B[b0 + prefix]) prefix++;
    push(a0, b0, prefix);
    a0 += prefix;
    b0 += prefix;
    let suffix = 0;
    while (a1 - suffix > a0 && b1 - suffix > b0 && A[a1 - suffix - 1] === B[b1 - suffix - 1]) suffix++;
    a1 -= suffix;
    b1 -= suffix;
    if (a0 < a1 && b0 < b1) {
      const anchors = uniqueAnchors(A, a0, a1, B, b0, b1);
      if (anchors.length) {
        let pa = a0;
        let pb = b0;
        for (const [ai, bi] of anchors) {
          // An earlier walk may have matched past this anchor already.
          if (ai < pa || bi < pb) continue;
          walk(pa, ai, pb, bi);
          push(ai, bi, 1);
          pa = ai + 1;
          pb = bi + 1;
        }
        walk(pa, a1, pb, b1);
      } else {
        for (const [ai, bi] of myers(A, a0, a1, B, b0, b1)) push(ai, bi, 1);
      }
    }
    push(a1, b1, suffix);
  };
  walk(0, A.length, 0, B.length);
  return blocks;
}

/** Longest ordered run of lines that appear exactly once on each side. */
function uniqueAnchors(
  A: Int32Array, a0: number, a1: number,
  B: Int32Array, b0: number, b1: number,
): [number, number][] {
  const seen = new Map<number, { a: number; b: number; na: number; nb: number }>();
  for (let i = a0; i < a1; i++) {
    const s = seen.get(A[i]!);
    if (s) s.na++;
    else seen.set(A[i]!, { a: i, b: -1, na: 1, nb: 0 });
  }
  for (let i = b0; i < b1; i++) {
    const s = seen.get(B[i]!);
    if (s) {
      s.nb++;
      s.b = i;
    }
  }
  const pairs = [...seen.values()].filter((s) => s.na === 1 && s.nb === 1).sort((x, y) => x.a - y.a);
  // Longest increasing subsequence over the b side.
  const tails: number[] = [];
  const prev = new Array<number>(pairs.length).fill(-1);
  pairs.forEach((p, i) => {
    let lo = 0;
    let hi = tails.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (pairs[tails[mid]!]!.b < p.b) lo = mid + 1;
      else hi = mid;
    }
    if (lo > 0) prev[i] = tails[lo - 1]!;
    tails[lo] = i;
  });
  const out: [number, number][] = [];
  for (let i = tails.at(-1) ?? -1; i >= 0; i = prev[i]!) out.push([pairs[i]!.a, pairs[i]!.b]);
  return out.reverse();
}

/** Matched index pairs of a shortest edit script, or none if the ranges are too different. */
function myers(
  A: Int32Array, a0: number, a1: number,
  B: Int32Array, b0: number, b1: number,
): [number, number][] {
  const n = a1 - a0;
  const m = b1 - b0;
  const max = Math.min(n + m, MAX_EDITS);
  const mid = max + 1;
  const v = new Int32Array(2 * max + 3);
  const trace: Int32Array[] = [];
  for (let d = 0; d <= max; d++) {
    // Diagonals -d-1..d+1 are all that step d reads.
    trace.push(v.slice(mid - d - 1, mid + d + 2));
    for (let k = -d; k <= d; k += 2) {
      const down = k === -d || (k !== d && v[mid + k - 1]! < v[mid + k + 1]!);
      let x = down ? v[mid + k + 1]! : v[mid + k - 1]! + 1;
      let y = x - k;
      while (x < n && y < m && A[a0 + x] === B[b0 + y]) {
        x++;
        y++;
      }
      v[mid + k] = x;
      if (x >= n && y >= m) return backtrack(trace, d, x, y, a0, b0);
    }
  }
  return [];
}

function backtrack(trace: Int32Array[], d: number, x: number, y: number, a0: number, b0: number) {
  const out: [number, number][] = [];
  for (; d >= 0; d--) {
    const row = trace[d]!;
    const at = (k: number) => row[k + d + 1]!;
    const k = x - y;
    const down = k === -d || (k !== d && at(k - 1) < at(k + 1));
    const px = d === 0 ? 0 : down ? at(k + 1) : at(k - 1);
    const py = d === 0 ? 0 : px - (down ? k + 1 : k - 1);
    while (x > px && y > py) {
      x--;
      y--;
      out.push([a0 + x, b0 + y]);
    }
    x = px;
    y = py;
  }
  return out.reverse();
}

export function hunks(a: readonly string[], b: readonly string[]): Hunk[] {
  const out: Hunk[] = [];
  let pa = 0;
  let pb = 0;
  for (const { a: ai, b: bi, len } of [...matchBlocks(a, b), { a: a.length, b: b.length, len: 0 }]) {
    if (ai > pa || bi > pb) out.push({ a0: pa, a1: ai, b0: pb, b1: bi });
    pa = ai + len;
    pb = bi + len;
  }
  return out;
}

/** Hunks of a unified diff, without the file header. Empty when nothing changed. */
export function unifiedHunks(before: string, after: string, context = 3): string {
  const a = splitLines(before);
  const b = splitLines(after);
  const groups: Hunk[][] = [];
  for (const h of hunks(a, b)) {
    const last = groups.at(-1);
    if (last && h.a0 - last.at(-1)!.a1 <= context * 2) last.push(h);
    else groups.push([h]);
  }
  const out: string[] = [];
  const line = (sign: string, text: string) =>
    out.push(sign + (text.endsWith('\n') ? text : `${text}\n\\ No newline at end of file\n`));
  for (const group of groups) {
    const first = group[0]!;
    const last = group.at(-1)!;
    const a0 = Math.max(0, first.a0 - context);
    const a1 = Math.min(a.length, last.a1 + context);
    const b0 = first.b0 - (first.a0 - a0);
    const b1 = last.b1 + (a1 - last.a1);
    const range = (s: number, e: number) => (e - s === 1 ? `${s + 1}` : `${e > s ? s + 1 : s},${e - s}`);
    out.push(`@@ -${range(a0, a1)} +${range(b0, b1)} @@\n`);
    let at = a0;
    for (const h of group) {
      while (at < h.a0) line(' ', a[at++]!);
      while (at < h.a1) line('-', a[at++]!);
      for (let i = h.b0; i < h.b1; i++) line('+', b[i]!);
    }
    while (at < a1) line(' ', a[at++]!);
  }
  return out.join('');
}
