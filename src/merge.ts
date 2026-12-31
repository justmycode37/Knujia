import { hunks, splitLines, type Hunk } from './diff.ts';
import { sameFile, type Delta, type Edit, type Entry, type FileKind, type FileRef, type Objects } from './objects.ts';
import { foldName } from './paths.ts';

/**
 * One disagreement. `yours` is the workspace, `trunk` is what has landed. `line` counts in the
 * merged file, markers included; `your_line` counts in your version.
 */
export type Region = { line: number; your_line: number; base: string; yours: string; trunk: string };

export type Conflict = {
  path: string;
  type: 'content' | 'both added' | 'binary' | 'you changed, trunk deleted' | 'you deleted, trunk changed' | 'path clash' | 'both renamed';
  /** What the workspace holds after a sync, and what is left to decide. */
  detail: string;
  /** Set when the file has conflict markers to resolve. */
  regions?: Region[];
};

export type TextMerge = {
  text: string;
  regions: Region[];
  /** Lines where both sides changed the same spot without contradicting each other, and both were kept. */
  keptBoth: number[];
};

export type Labels = { yours: string; trunk: string };
const DEFAULT_LABELS: Labels = { yours: 'your work', trunk: 'landed' };

// Distinct from Git's own labels, so a file about merge conflicts isn't mistaken for one.
const OPEN = '<<<<<<< yours: ';
const BASE = '||||||| before';
const SPLIT = '=======';
const CLOSE = '>>>>>>> trunk: ';

export const hasMarkers = (text: string) => /^(<<<<<<< yours: |>>>>>>> trunk: |\|\|\|\|\|\|\| before\r?$)/m.test(text);

/**
 * Three-way merge by lines. Text is handled as latin1, one character per byte, so bytes that
 * aren't valid UTF-8 survive untouched.
 *
 * Like Git, it calls changes to neighbouring lines a conflict. With `keepBoth` it doesn't, and it
 * also keeps two separate additions in the same place.
 */
export function mergeText(
  base: string, yours: string, trunk: string,
  options: { keepBoth?: boolean; labels?: Labels } = {},
): TextMerge {
  const labels = options.labels ?? DEFAULT_LABELS;
  const b = splitLines(base);
  const y = splitLines(yours);
  const t = splitLines(trunk);
  const sides = { y: hunks(b, y), t: hunks(b, t) };
  const out: string[] = [];
  const regions: Region[] = [];
  const keptBoth: number[] = [];
  const at = { y: 0, t: 0 };
  // How far each side's line numbers are ahead of the base's.
  const shift = { y: 0, t: 0 };
  let done = 0;

  const next = (side: 'y' | 't') => sides[side][at[side]];
  /** Takes the changes of one side that belong to a range ending at `end`. */
  const take = (side: 'y' | 't', end: number): { end: number; hunks: Hunk[] } => {
    const taken: Hunk[] = [];
    for (let h = next(side); h && (options.keepBoth ? h.a0 < end : h.a0 <= end); h = next(side)) {
      at[side]++;
      taken.push(h);
      end = Math.max(end, h.a1);
    }
    return { end, hunks: taken };
  };
  let last: 'y' | 't' | undefined;

  while (next('y') || next('t')) {
    const start = Math.min(next('y')?.a0 ?? Infinity, next('t')?.a0 ?? Infinity);
    let end = start;
    const mine: Hunk[] = [];
    const theirs: Hunk[] = [];
    if (options.keepBoth) {
      // What is added in front of a line has nothing to do with a change to that line.
      const first = { y: next('y')?.a0 === start && next('y'), t: next('t')?.a0 === start && next('t') };
      const adds = { y: first.y && first.y.a1 === start, t: first.t && first.t.a1 === start };
      const only = adds.y && !adds.t ? 'y' : adds.t && !adds.y ? 't' : undefined;
      for (const side of ['y', 't'] as const) {
        const h = first[side];
        if (!h || (only && only !== side)) continue;
        at[side]++;
        (side === 'y' ? mine : theirs).push(h);
        end = Math.max(end, h.a1);
      }
    }
    // Grow the range until neither side has another change in it.
    for (;;) {
      const a = take('y', end);
      const c = take('t', a.end);
      append(mine, a.hunks);
      append(theirs, c.hunks);
      if (c.end === end && !a.hunks.length && !c.hunks.length) break;
      end = c.end;
    }
    // Neighbours were both kept. That is a guess, so it is reported.
    const side = mine.length && theirs.length ? undefined : mine.length ? 'y' : 't';
    if (start === done && last && side && side !== last) keptBoth.push(out.length + 1);
    last = side;
    append(out, b.slice(done, start));
    done = end;
    const range = (lines: string[], side: 'y' | 't', used: Hunk[]) => {
      const from = start + shift[side];
      for (const h of used) shift[side] += h.b1 - h.b0 - (h.a1 - h.a0);
      return lines.slice(from, end + shift[side]);
    };
    const shiftBefore = shift.y;
    const yl = range(y, 'y', mine);
    const tl = range(t, 't', theirs);
    const bl = b.slice(start, end);

    if (!theirs.length || same(yl, tl)) append(out, yl);
    else if (!mine.length) append(out, tl);
    else if (options.keepBoth && !bl.length && independent(yl, tl)) {
      keptBoth.push(out.length + 1);
      append(out, closed(tl));
      append(out, yl);
    } else {
      // Lines both sides agree on at the edges are not part of the disagreement.
      let head = 0;
      while (head < yl.length && head < tl.length && yl[head] === tl[head]) head++;
      let tail = 0;
      while (tail < yl.length - head && tail < tl.length - head && yl.at(-1 - tail) === tl.at(-1 - tail)) tail++;
      const mid = (lines: string[]) => lines.slice(head, lines.length - tail);
      append(out, yl.slice(0, head));
      regions.push({
        line: out.length + 1,
        your_line: start + shiftBefore + head + 1,
        base: utf8(bl.join('')),
        yours: utf8(mid(yl).join('')),
        trunk: utf8(mid(tl).join('')),
      });
      append(out, [
        `${OPEN}${latin1(labels.yours)}\n`, ...closed(mid(yl)),
        `${BASE}\n`, ...closed(bl),
        `${SPLIT}\n`, ...closed(mid(tl)),
        `${CLOSE}${latin1(labels.trunk)}\n`,
        ...yl.slice(yl.length - tail),
      ]);
    }
  }
  append(out, b.slice(done));
  return { text: out.join(''), regions, keptBoth };
}

/** Like push(...more), which overflows the stack when a file has 100,000 lines. */
function append<T>(list: T[], more: T[]) {
  for (const item of more) list.push(item);
}

const utf8 = (text: string) => Buffer.from(text, 'latin1').toString('utf8');
const latin1 = (text: string) => Buffer.from(text.replace(/\s+/g, ' '), 'utf8').toString('latin1');
const same = (a: string[], b: string[]) => a.length === b.length && a.every((line, i) => line === b[i]);

/** Makes sure a block ends with a line break, so what follows starts on its own line. */
function closed(lines: string[]): string[] {
  const last = lines.at(-1);
  return last === undefined || last.endsWith('\n') ? lines : [...lines.slice(0, -1), `${last}\n`];
}

/**
 * Whether two additions at the same spot look like separate things, such as two new functions
 * or two list entries. Additions that open alike are more likely two versions of one thing.
 */
function independent(a: string[], b: string[]): boolean {
  const words = (lines: string[]) => lines.map((l) => l.trim()).filter((l) => /\w/.test(l));
  const x = words(a);
  const y = words(b);
  if (!x.length || !y.length || x[0] === y[0]) return false;
  const inside = (p: string[], q: string[]) => p.every((line) => q.includes(line));
  return !inside(x, y) && !inside(y, x);
}

const MAX_TEXT = 4 * 1024 * 1024;
const isText = (data: Buffer) => data.length <= MAX_TEXT && !data.subarray(0, 8000).includes(0);

export type FileMerge = { file: FileRef; data?: Buffer; regions: Region[]; keptBoth: number[]; binary: boolean };

export type TreeMerge = {
  tree: string;
  conflicts: Conflict[];
  /** Files changed on both sides that merged cleanly. */
  merged: string[];
  keptBoth: { path: string; line: number }[];
};

export type MergeOptions = { keepBoth?: boolean; labels?: (path: string) => Labels };

function mergeKind(base: FileKind | undefined, yours: FileKind, trunk: FileKind): FileKind {
  return yours === base ? trunk : yours;
}

/** Merges one file changed on both sides. Stores nothing: `data` is the content to store. */
export function mergeFile(
  objects: Objects, base: FileRef | null, yours: FileRef, trunk: FileRef,
  options: { keepBoth?: boolean; labels?: Labels } = {},
): FileMerge {
  const kind = mergeKind(base?.kind, yours.kind, trunk.kind);
  const clean = (file: FileRef) => ({ file: { ...file, kind }, regions: [], keptBoth: [], binary: false });
  const whole: FileMerge = { file: yours, regions: [], keptBoth: [], binary: true };
  if ([base, yours, trunk].some((f) => f?.kind === 'l')) return whole;
  if (yours.hash === trunk.hash || base?.hash === trunk.hash) return clean(yours);
  if (base?.hash === yours.hash) return clean(trunk);
  const contents = [base, yours, trunk].map((f) => (f ? objects.blob(f.hash) : Buffer.alloc(0)));
  if (!contents.every(isText)) return whole;
  const [b, y, t] = contents.map((data) => data.toString('latin1')) as [string, string, string];
  // Two versions of a new file are never both kept: that would paste one after the other.
  const result = mergeText(b, y, t, { ...options, keepBoth: options.keepBoth && !!base });
  const data = Buffer.from(result.text, 'latin1');
  return { file: { kind, hash: '' }, data, regions: result.regions, keptBoth: result.keptBoth, binary: false };
}

/** How alike two files are, from 0 to 1: the share of lines they have in common, in any order. */
function likeness(objects: Objects, lines: (hash: string) => string[], a: FileRef, b: FileRef): number {
  const [x, y] = [objects.blobSize(a.hash), objects.blobSize(b.hash)];
  if (a.kind === 'l' || b.kind === 'l' || x < 40 || y > x * 2.5 || y < x / 2.5) return 0;
  const [old, now] = [lines(a.hash), lines(b.hash)];
  const counts = new Map<string, number>();
  for (const line of old) counts.set(line, (counts.get(line) ?? 0) + 1);
  let common = 0;
  for (const line of now) {
    const left = counts.get(line) ?? 0;
    if (!left) continue;
    common++;
    counts.set(line, left - 1);
  }
  return (2 * common) / (old.length + now.length || 1);
}

const fileName = (path: string) => path.slice(path.lastIndexOf('/') + 1);

/**
 * Which added files are really moved ones: new path to old path. Every old file has at most one
 * new place and the other way round, so that two files never end up in one.
 */
export function renames(objects: Objects, deltas: Delta[]): Map<string, string> {
  const found = new Map<string, string>();
  let gone = deltas.filter((d) => d.before && !d.after);
  const added = new Set(deltas.filter((d) => !d.before && d.after));
  if (!gone.length || !added.size) return found;
  const byContent = Map.groupBy(added, (d) => d.after!.hash);
  // The same content first. Of several, one that kept its name.
  for (const keepsName of [true, false]) {
    gone = gone.filter((d) => {
      const to = byContent.get(d.before!.hash)?.find((a) => added.has(a) && (!keepsName || fileName(a.path) === fileName(d.path)));
      if (!to) return true;
      found.set(to.path, d.path);
      added.delete(to);
      return false;
    });
  }
  // Comparing contents is quadratic, so a huge restructure only gets the exact matches.
  if (gone.length * added.size > 2500) return found;
  const known = new Map<string, string[]>();
  const lines = (hash: string) => {
    let list = known.get(hash);
    if (!list) {
      const data = objects.blob(hash);
      list = isText(data) ? splitLines(data.toString('latin1')).map((l) => l.trim()).filter(Boolean) : [];
      known.set(hash, list);
    }
    return list;
  };
  // The best match of all goes first, so the order of the paths doesn't decide.
  const pairs = gone.flatMap((from) => [...added].map((to) => ({ from, to, score: likeness(objects, lines, from.before!, to.after!) })))
    .filter((p) => p.score >= 0.6).sort((a, b) => b.score - a.score);
  const used = new Set<Delta>();
  for (const { from, to } of pairs) {
    if (used.has(from) || used.has(to)) continue;
    used.add(from).add(to);
    found.set(to.path, from.path);
  }
  return found;
}

/**
 * Three-way merge of whole snapshots. The result starts from trunk and adds the workspace's
 * changes. Conflicted files are in it too, with markers, so a sync can write them out.
 */
export function mergeTrees(
  objects: Objects, base: string, yours: string, trunk: string, options: MergeOptions = {},
): TreeMerge {
  const result: TreeMerge = { tree: trunk, conflicts: [], merged: [], keptBoth: [] };
  if (yours === base || yours === trunk) return result;
  if (trunk === base) return { ...result, tree: yours };

  const mine = objects.diff(base, yours);
  const theirs = new Map(objects.diff(base, trunk).map((d) => [d.path, d]));
  /** Where a side moved its deleted files, worked out when it is first needed. */
  const moves = (deltas: () => Delta[]) => {
    let to: Map<string, Delta> | undefined;
    return (path: string) => {
      if (!to) {
        const byPath = new Map(deltas().map((d) => [d.path, d]));
        to = new Map([...renames(objects, deltas())].map(([now, before]) => [before, byPath.get(now)!]));
      }
      return to.get(path);
    };
  };
  const iMoved = moves(() => mine);
  const theyMoved = moves(() => [...theirs.values()]);
  const edits = new Map<string, FileRef | null>();

  const settle = (path: string, from: FileRef | null, y: FileRef, t: FileRef) => {
    const m = mergeFile(objects, from, y, t, { keepBoth: options.keepBoth, labels: options.labels?.(path) });
    if (m.binary) {
      edits.set(path, y);
      result.conflicts.push({
        path, type: 'binary',
        detail: 'Both sides changed this file and it can\'t be merged by lines. Your version is in place. Keep it, or replace it with trunk\'s.',
      });
      return;
    }
    edits.set(path, m.data ? { kind: m.file.kind, hash: objects.putBlob(m.data) } : m.file);
    if (m.regions.length) {
      result.conflicts.push({
        path, type: from ? 'content' : 'both added', regions: m.regions,
        detail: 'Both versions are in the file between conflict markers. Edit it so both intents survive, then remove the markers.',
      });
    } else {
      result.merged.push(path);
      for (const line of m.keptBoth) result.keptBoth.push({ path, line });
    }
  };

  for (const d of mine) {
    if (edits.has(d.path)) continue;
    const t = theirs.get(d.path);
    if (!t) edits.set(d.path, d.after);
    else if (sameFile(d.after, t.after)) {
      if (!d.before || d.after) continue;
      // Both sides removed it. If both moved it, to different places, there would be two copies.
      const here = iMoved(d.path);
      const there = theyMoved(d.path);
      if (here && there && here.path !== there.path) {
        result.conflicts.push({
          path: here.path, type: 'both renamed',
          detail: `You moved ${d.path} here, and trunk moved it to ${there.path}. Both copies are in place. Keep one.`,
        });
      }
    } else if (d.after && t.after) settle(d.path, d.before, d.after, t.after);
    else if (t.after) {
      const moved = iMoved(d.path);
      if (moved && !theirs.has(moved.path)) {
        settle(moved.path, d.before, moved.after!, t.after);
        edits.set(d.path, null);
      } else {
        result.conflicts.push({
          path: d.path, type: 'you deleted, trunk changed',
          detail: 'Trunk\'s changed version is in place. Delete it again if it should still go.',
        });
      }
    } else {
      const moved = theyMoved(d.path);
      if (moved && !mine.some((m) => m.path === moved.path)) {
        settle(moved.path, d.before, d.after!, moved.after!);
      } else {
        edits.set(d.path, d.after);
        result.conflicts.push({
          path: d.path, type: 'you changed, trunk deleted',
          detail: 'Your changed version is in place. Delete it if it should go.',
        });
      }
    }
  }

  const asides = new Map<string, string>();
  for (;;) {
    const list: Edit[] = [...edits].map(([path, file]) => ({ path, file }));
    const applied = objects.apply(trunk, list);
    if (!applied.collisions.length) return { ...result, tree: applied.tree };
    for (const path of applied.collisions) {
      const file = edits.get(path)!;
      const aside = asidePath(objects, trunk, path, edits, asides);
      edits.delete(path);
      edits.set(aside, file);
      result.conflicts = result.conflicts.filter((c) => c.path !== path);
      result.merged = result.merged.filter((p) => p !== path);
      result.conflicts.push({
        path: aside, type: 'path clash',
        detail: `Trunk has a file or folder whose name clashes with ${path}, so yours is here instead. Move it to a name that's free.`,
      });
    }
  }
}

/**
 * Renames the part of a path that clashes with something in the snapshot, to a name nothing else
 * has. `asides` remembers it, so that everything from one directory stays together.
 */
function asidePath(objects: Objects, tree: string, path: string, edits: Map<string, unknown>, asides: Map<string, string>): string {
  const parts = path.split('/');
  let at: Entry[] = objects.tree(tree);
  let i = 0;
  for (; i < parts.length - 1; i++) {
    const twin = at.find((e) => foldName(e[0]) === foldName(parts[i]!));
    if (twin?.[0] !== parts[i] || twin[1] !== 'd') break;
    at = objects.tree(twin[2]);
  }
  const clash = parts.slice(0, i + 1).join('/');
  let aside = asides.get(clash);
  if (!aside) {
    const taken = new Set(at.map((e) => foldName(e[0])));
    const above = parts.slice(0, i).map((part) => `${part}/`).join('');
    for (const other of edits.keys()) if (other.startsWith(above)) taken.add(foldName(other.slice(above.length).split('/')[0]!));
    let name = `${parts[i]}.yours`;
    for (let n = 2; taken.has(foldName(name)); n++) name = `${parts[i]}.yours-${n}`;
    aside = above + name;
    asides.set(clash, aside);
  }
  return [aside, ...parts.slice(i + 1)].join('/');
}
