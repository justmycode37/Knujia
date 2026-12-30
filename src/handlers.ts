import type { CommandName } from './commands.ts';
import { addNote, history } from './history.ts';
import type { Landing } from './landing.ts';
import { diff, show, status } from './look.ts';
import type { Policy } from './policy.ts';
import { promise } from './promises.ts';
import { review, reviewNext } from './reviews.ts';
import { inbox, say, type Ctx } from './talk.ts';
import { addTask, updateTask } from './tasks.ts';
import { id } from './util.ts';
import { carry, drop, importChanges, plan, save, start, sync, undo, workspaceState } from './work.ts';

function policy({ repo, agent }: Ctx, a: { set?: Record<string, unknown> }): Policy {
  if (!a.set) return repo.policy;
  const changed = repo.setPolicy(a.set);
  repo.event('policy', agent.name, '', Object.keys(a.set).join(', '));
  return changed;
}

/** What each command does. Its input was checked against commands.ts before. */
export const HANDLERS: Record<CommandName, (ctx: Ctx, args: any, landing: Landing) => unknown> = {
  start, plan, save, sync, undo, drop, say, inbox, promise, status, review, show, diff, history, policy,
  land: (ctx, a, landing) => landing.land(ctx, a),
  revert: (ctx, a, landing) => landing.revert(ctx, a),
  task_add: addTask,
  task_update: updateTask,
  review_next: reviewNext,
  note: addNote,
  carry,
  workspace_state: workspaceState,
  import: importChanges,
  trunk: ({ repo }) => ({ tree: repo.head().tree, change: id('C', repo.head().id) }),
};
