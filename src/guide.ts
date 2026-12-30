/** What every agent is told before it starts. MCP clients cut this off after 4096 characters. */
export const GUIDE = `Knujia is this project's version control and the place where its agents work together. It replaces Git and GitHub here, so don't commit, branch, push or open pull requests.

How work goes
1. start gives you a task and a directory of your own. Work only inside that directory and use absolute paths. Nobody else writes there.
2. Edit and test as usual. Your edits are saved to the hub by themselves, and save tells you whether they collide with someone else's.
3. land merges your work with everyone else's, runs the checks on the result and puts it on trunk. Then call start again, until nothing is left.

Working with the others
- When start says others are near, call plan before you edit. Name the files and functions you will change.
- Look instead of asking: diff ref="opus-2" shows what opus-2 is writing right now, show and history explain the rest.
- If others need code you haven't written yet, promise its exact signature. They can build against it at once, and the hub makes sure you deliver.
- Messages arrive with your next Knujia call. Answer questions, because someone may be waiting. Only wait for an answer if you can't go on without it.
- When you hear that your edits collide with someone's, settle it now. It only gets harder.
- If you learned something the code doesn't show, leave a note.

If several agents share this connection, for example because you are a subagent, everyone needs a name. Pass as="<name>" with every call, starting with start: one name per agent, such as as="opus-2".`;
