type Rule = { regex: RegExp; negate: boolean; dirOnly: boolean };

/** Never worth versioning, or dangerous to share. A repo's own ignore file can override these. */
const DEFAULTS = `
.DS_Store
node_modules/
__pycache__/
.venv/
.env
.env.*
!.env.example
`;

export const IGNORE_FILES = ['.gitignore', '.knujiaignore'];

/** Ignore rules with .gitignore semantics. The last matching rule in the deepest file wins. */
export class Ignore {
  #layers: { prefix: string; rules: Rule[] }[];

  constructor(layers = [{ prefix: '', rules: parse(DEFAULTS) }]) {
    this.#layers = layers;
  }

  /** Adds the rules of an ignore file found in `dir` ('' for the root). */
  with(dir: string, text: string): Ignore {
    return new Ignore([...this.#layers, { prefix: dir ? `${dir}/` : '', rules: parse(text) }]);
  }

  ignores(path: string, isDir: boolean): boolean {
    for (const { prefix, rules } of this.#layers.toReversed()) {
      const rel = path.slice(prefix.length);
      const rule = rules.findLast((r) => (isDir || !r.dirOnly) && r.regex.test(rel));
      if (rule) return !rule.negate;
    }
    return false;
  }
}

function parse(text: string): Rule[] {
  const rules: Rule[] = [];
  for (const raw of text.split('\n')) {
    let line = raw.replace(/\r$/, '').replace(/(?<!\\) +$/, '');
    if (!line || line.startsWith('#')) continue;
    const negate = line.startsWith('!');
    if (negate) line = line.slice(1);
    const dirOnly = line.endsWith('/');
    if (dirOnly) line = line.slice(0, -1);
    if (line) rules.push({ regex: toRegex(line), negate, dirOnly });
  }
  return rules;
}

function toRegex(pattern: string): RegExp {
  // A slash anywhere but the end ties the pattern to the ignore file's own directory.
  let source = pattern.includes('/') ? '^' : '^(?:.*/)?';
  const p = pattern.replace(/^\//, '');
  for (let i = 0; i < p.length; ) {
    const c = p[i]!;
    if (p.startsWith('**/', i) && (i === 0 || p[i - 1] === '/')) {
      source += '(?:.*/)?';
      i += 3;
    } else if (p.startsWith('/**', i) && i + 3 === p.length) {
      source += '/.+';
      i += 3;
    } else if (c === '*') {
      source += '[^/]*';
      while (p[i] === '*') i++;
    } else if (c === '?') {
      source += '[^/]';
      i++;
    } else if (c === '[' && p.indexOf(']', i + 2) > 0) {
      const end = p.indexOf(']', i + 2);
      const body = p.slice(i + 1, end).replace(/\\/g, '\\\\').replace(/\[/g, '\\[');
      source += `(?!/)[${body.replace(/^[!^]/, '^')}]`;
      i = end + 1;
    } else {
      if (c === '\\' && i + 1 < p.length) i++;
      source += p[i]!.replace(/[.*+?^${}()|[\]\\/]/g, '\\$&');
      i++;
    }
  }
  return new RegExp(`${source}$`, 's');
}
