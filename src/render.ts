/**
 * Turns a reply into text. Agents and people both read this better than JSON, and it costs fewer
 * tokens: no quotes, braces or escaped line breaks. Long texts go last, untouched.
 */
export function render(value: unknown): string {
  if (!isObject(value)) return scalar(value);
  const fields = Object.entries(value).filter(([, v]) => v !== undefined && v !== null);
  const raw = fields.filter(([, v]) => typeof v === 'string' && v.split('\n').length > 6) as [string, string][];
  const lines = fields.filter(([key]) => !raw.some(([k]) => k === key)).map(([k, v]) => field(k, v, ''));
  return [...lines, ...raw.map(([k, v]) => `--- ${label(k)} ---\n${v.replace(/\n$/, '')}`)].join('\n');
}

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);
const scalar = (v: unknown) => (typeof v === 'string' ? v : JSON.stringify(v) ?? '');
const label = (key: string) => key.replaceAll('_', ' ');

function field(key: string, value: unknown, indent: string): string {
  const name = `${indent}${label(key)}:`;
  const deeper = `${indent}  `;
  if (typeof value === 'string') {
    if (!value.includes('\n')) return `${name} ${value}`;
    return `${name}\n${value.replace(/\n$/, '').split('\n').map((l) => (l ? deeper + l : l)).join('\n')}`;
  }
  if (Array.isArray(value)) return value.length ? `${name}\n${value.map((v) => item(v, indent)).join('\n')}` : `${name} none`;
  if (isObject(value)) return `${name}\n${Object.entries(value).filter(([, v]) => v !== undefined && v !== null).map(([k, v]) => field(k, v, deeper)).join('\n')}`;
  return `${name} ${scalar(value)}`;
}

function item(value: unknown, indent: string): string {
  if (isObject(value)) {
    const body = Object.entries(value).filter(([, v]) => v !== undefined && v !== null).map(([k, v]) => field(k, v, `${indent}  `)).join('\n');
    return `${indent}- ${body.slice(indent.length + 2)}`;
  }
  return `${indent}- ${scalar(value).split('\n').join(`\n${indent}  `)}`;
}
