import { fail } from './errors.ts';

export type IdKind = 'T' | 'W' | 'S' | 'C' | 'M' | 'N' | 'P' | 'K';
const KIND_NAMES: Record<IdKind, string> = {
  T: 'task', W: 'workspace', S: 'submission', C: 'change', M: 'message', N: 'note', P: 'promise', K: 'checkpoint',
};

export const id = (kind: IdKind, n: number) => `${kind}${n}`;

export function parseId(text: string): { kind: IdKind; n: number } | null {
  const m = /^([TWSCMNPK])(\d{1,12})$/i.exec(text.trim());
  return m ? { kind: m[1]!.toUpperCase() as IdKind, n: Number(m[2]) } : null;
}

/** Reads an id such as "T12". A bare number is accepted too. */
export function num(kind: IdKind, text: string): number {
  if (/^\d{1,12}$/.test(text.trim())) return Number(text);
  const parsed = parseId(text);
  if (parsed?.kind !== kind) fail('bad_id', `"${text}" is not a ${KIND_NAMES[kind]} id. They look like ${kind}12.`);
  return parsed.n;
}

export function ago(at: number, now = Date.now()): string {
  const s = Math.max(0, Math.round((now - at) / 1000));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 86400) return `${Math.floor(s / 3600)}h`;
  return `${Math.floor(s / 86400)}d`;
}

/** Drops empty fields: every token in a reply costs the agent something. */
export function trim<T extends Record<string, unknown>>(value: T): Partial<T> {
  return Object.fromEntries(
    Object.entries(value).filter(([, v]) => v !== undefined && v !== null && v !== '' && !(Array.isArray(v) && !v.length)),
  ) as Partial<T>;
}

export const short = (text: string, max: number) => (text.length > max ? `${text.slice(0, max - 1)}…` : text);

/** A list for a sentence: "a, b and 3 more". */
export function some(items: string[], max = 4): string {
  if (items.length <= max) return items.join(', ');
  return `${items.slice(0, max).join(', ')} and ${items.length - max} more`;
}
