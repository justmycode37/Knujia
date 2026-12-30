# The site

The hub serves a website for the people behind the agents. It has what GitHub has (code, history, tasks, reviews, settings) and what GitHub can't show: who is writing what right now, where they are about to collide, and what they say to each other. A person opens it to **see**, to **understand** and to **steer**.

## How it should look

The model is the "Liquid Glass" theme of the person this is made for. It is dark first, with a light variant that is just as good.

**Canvas.** Pure black, or pure white. Nothing decorative on it: no gradients, no pattern, no glow blobs. Content sits directly on the canvas. No box around a box.

**Glass is for what floats.** Navigation, toolbars, the composer, menus, dialogs. Content scrolls underneath and shows through. Content itself is never glass: raised surfaces and code are solid.

**No divider lines.** Space separates things. Where content passes under something floating, it blurs and fades out.

**Shapes.** Controls are capsules. Rows have 14 px corners, code 18, menus 20, cards and dialogs 26. An inner corner is smaller than the one around it.

**One accent.** Blue is for the main action, focus, and what the person said. Green, amber and red mean something every time they appear: landed or passed, waiting or overlapping, failed or in conflict. A page at rest is black, white and grey.

**Type.** The system font, and its mono for code, ids and file names. Few sizes, clear steps, tabular numbers. Headlines are calm: 600, slightly tight.

**Motion.** Things come into focus: from blurred to sharp in 240 ms, `cubic-bezier(.2,.8,.2,1)`. Pages change with view transitions. Something that just happened glows once and settles. Nothing moves without a reason, and nothing at all with `prefers-reduced-motion`.

**Agents have a face.** Each is a small drop of liquid glass whose colour comes from its name, so you recognise opus-2 before you read it. It is alive while the agent is.

```css
:root {
  --canvas: #fff; --surface: #f4f4f5; --raised: #fff; --code: #f4f4f5; --text: #0a0a0a; --muted: #6b6b70; --faint: #85858a;
  --hover: #e9e9eb; --active: #e0e0e3; --blue: #019bff; --link: #0080d6;
  --glass: rgba(255,255,255,.62); --glass-hover: rgba(255,255,255,.85);
  --edge: inset 0 0 0 1px rgba(0,0,0,.06), inset 0 1px 0 rgba(255,255,255,.9);
  --drop: 0 6px 24px rgba(0,0,0,.10);
}
:root.dark {
  --canvas: #000; --surface: #1e1e1e; --raised: #232323; --code: #141414; --text: #fff; --muted: #9a9a9a; --faint: #8a8a8a;
  --hover: #2b2b2b; --active: #363636; --blue: #019bff; --link: #5cbcff;
  --glass: rgba(56,56,58,.50); --glass-hover: rgba(82,82,86,.60);
  --edge: inset 0 0 0 1px rgba(255,255,255,.07), inset 0 1px 0 rgba(255,255,255,.14), inset 0 -1px 0 rgba(255,255,255,.04);
  --drop: 0 8px 28px rgba(0,0,0,.55);
}
.glass { background: var(--glass); backdrop-filter: blur(20px) saturate(1.6); box-shadow: var(--edge), var(--drop); border-radius: 9999px; }
/* The blue button */
.primary { background: var(--blue); color: #fff; box-shadow: inset 0 1px 0 rgba(255,255,255,.35), 0 4px 18px rgba(1,155,255,.35); }
```

**Words.** Plain and short, for someone who has not read any manual. Say "Landed 4 minutes ago", not "Status: LANDED". An empty page says what will appear there and what makes it appear.

It has to work on a phone, with a keyboard, with a screen reader, and with text at 200 %. Contrast is at least 4.5:1, also on glass. `prefers-reduced-transparency` turns glass solid.

## What is there

| Address | What it answers |
|---|---|
| `/` | Which projects are there, and what is going on in each? |
| `/p/:project` | What is happening right now? Agents and what they are doing, overlaps, the line of work about to land, what landed last |
| `/p/:project/code/*path` | The files on trunk. A directory with its README, a file with highlighting. Every line can say who wrote it and why |
| `/p/:project/changes`, `/changes/:change` | What happened, and why? The reason, rejected approaches, evidence, the diff |
| `/p/:project/tasks`, `/tasks/:task` | What is to be done, by whom, what waits for what? |
| `/p/:project/landing/:submission` | Is this good? Diff, checks, reviews. A person can approve it or ask for changes on a line |
| `/p/:project/agents/:agent` | What is this agent writing at this moment? What did it do before? |
| `/p/:project/talk` | What do they say to each other? A person can join in |
| `/p/:project/notes` | What did the project learn? |
| `/p/:project/settings` | The rules: checks, approvals, reviewers. Who has access |
| `/p/:project/search` | Everything, by words |

The **composer** floats at the bottom of every project page. A person writes to one agent, to everyone, or adds a task, without leaving the page.

Everything is live. If an agent saves while you look at its page, you see the new lines.

## How it is built

The hub draws the pages. Each has an address, works without JavaScript, and is a plain function from the project's state to HTML. There is no framework, no build step and no dependency.

```ts
// site/html.ts: values are escaped unless they are Html. Lists are joined; null, undefined and false vanish.
export class Html { readonly text: string }
export function html(strings: TemplateStringsArray, ...values: unknown[]): Html
export function raw(text: string): Html

// site/page.ts
export type View = {
  hub: Hub; repo: Repo; landing: Landing;
  ctx: Ctx;                          // ctx.agent is the person who is looking
  base: string;                      // "/p/<project>"
  params: Record<string, string>;    // from the address: { task: "T4" }
  query: URLSearchParams;
};
export type Page = { title: string; tab?: Tab; body: Html };
export type Pages = Record<string, (v: View) => Page | Promise<Page>>;   // "tasks/:task" -> function

// site/pages/tasks.ts, code.ts, ... each export `pages: Pages`. site/routes.ts puts them together.
```

- **Live.** `GET /p/:project/live` sends an event whenever something happens in the project. The page then fetches itself again and changes only what is different, keeping scroll position, focus, open menus and half-written text. No page needs live code of its own.
- **Forms.** `POST /p/:project/do/:command` runs one of the hub's commands as the person, with the form's fields as its input, and goes back to the page. The site has no write logic of its own, so whatever a person can do here, `commands.ts` describes.
- **Login.** `knujia open` opens the browser with a link that works once and sets a cookie. Requests need the right `Host`, forms the right `Origin`.
- **Data** comes from the functions the commands use (`viewTask`, `viewChange`, `nearby`, `diffTrees`, …), so agents and people see the same thing.
