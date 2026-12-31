import { fail } from './errors.ts';

export type Check = { name: string; run: string; timeout_s: number };

export type Policy = {
  /** Commands that must pass on the merged result before anything lands. */
  checks: Check[];
  /** Approvals needed from agents other than the author. */
  approvals: number;
  /** "other_model" counts only reviewers that run on a different model than the author. */
  reviewers: 'any' | 'other_model';
  /** Reviewers can't see each other's verdicts until they have given their own. */
  blind_reviews: boolean;
  /** When two agents add things in the same place or change neighbouring lines, keep both. Only done if there are checks to catch a wrong guess. */
  keep_both: boolean;
  /** How many queued submissions are checked ahead of time. */
  parallel_checks: number;
  /** An agent silent for this long loses its task to the pool. Its saved work is handed on. */
  agent_timeout_min: number;
  max_file_mb: number;
};

export const DEFAULT_POLICY: Policy = {
  checks: [],
  approvals: 0,
  reviewers: 'any',
  blind_reviews: true,
  keep_both: true,
  parallel_checks: 2,
  agent_timeout_min: 30,
  max_file_mb: 20,
};

const LIMITS = {
  approvals: [0, 10],
  parallel_checks: [1, 16],
  agent_timeout_min: [1, 1440],
  max_file_mb: [1, 60],
} as const;

export function updatePolicy(current: Policy, patch: Record<string, unknown>): Policy {
  const bad = (message: string): never => fail('bad_policy', message);
  const next: Record<string, unknown> = { ...current };
  for (const [key, value] of Object.entries(patch)) {
    if (!(key in DEFAULT_POLICY)) bad(`Unknown setting "${key}". Settings: ${Object.keys(DEFAULT_POLICY).join(', ')}.`);
    if (key === 'checks') next.checks = parseChecks(value, bad);
    else if (key === 'reviewers') {
      if (value !== 'any' && value !== 'other_model') bad('reviewers must be "any" or "other_model".');
      next.reviewers = value;
    } else if (key in LIMITS) {
      const [min, max] = LIMITS[key as keyof typeof LIMITS];
      if (!Number.isInteger(value) || (value as number) < min || (value as number) > max) {
        bad(`${key} must be a whole number from ${min} to ${max}.`);
      }
      next[key] = value;
    } else {
      if (typeof value !== 'boolean') bad(`${key} must be true or false.`);
      next[key] = value;
    }
  }
  return next as Policy;
}

function parseChecks(value: unknown, bad: (message: string) => never): Check[] {
  if (!Array.isArray(value)) return bad('checks must be a list like [{"name": "test", "run": "npm test"}].');
  const names = new Set<string>();
  return value.map((item) => {
    const { name, run, timeout_s = 600 } = (item ?? {}) as Partial<Check>;
    if (typeof name !== 'string' || !/^[\w .-]{1,40}$/.test(name)) bad('Each check needs a short name.');
    if (names.has(name!)) bad(`Two checks are named "${name}".`);
    names.add(name!);
    if (typeof run !== 'string' || !run.trim()) bad(`Check "${name}" needs a command in "run".`);
    if (!Number.isInteger(timeout_s) || timeout_s < 1 || timeout_s > 7200) bad(`Check "${name}": timeout_s must be 1 to 7200.`);
    return { name: name!, run: run!, timeout_s };
  });
}
