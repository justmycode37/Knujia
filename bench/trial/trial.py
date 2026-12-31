#!/usr/bin/env python3
"""The same team, the same product and the same tasks: once with Git and pull requests, once with
Knujia. README.md says what is measured, and why.

    trial.py git|knujia [--model claude-haiku-5-5] [--agents 3] [--runs 1] [--no-crash] [--keep]

Without --model, scripted agents do it. They think of nothing and cost nothing, so what they need
is what the tools need."""

import argparse
import importlib.machinery
import importlib.util
import json
import os
import re
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from pathlib import Path

sys.dont_write_bytecode = True
import tasks  # noqa: E402

HERE = Path(__file__).resolve().parent
TESTS = ["python3", "-B", "-m", "unittest", "-q"]
WAITS = re.compile(r"\bsleep\b|\bnews\b|\bwait.s\b")
NO_CACHE = shutil.ignore_patterns("__pycache__")
NAMES = ["ann", "ben", "cem", "dan", "eve", "fay"]
# Nothing of the person who runs this may leak in: not their rules, their accounts, or their hub.
PRIVATE = re.compile(r"^(CLAUDE|CODEX|KNUJIA|GIT_|GH_|GITHUB_|T3)")
CLEAN = {**{k: v for k, v in os.environ.items() if not PRIVATE.match(k)}, "CLAUDE_CODE_DISABLE_AUTO_MEMORY": "1"}


def run(*args, check=True, **more):
    done = subprocess.run([str(a) for a in args], capture_output=True, text=True, **more)
    if check and done.returncode:
        raise RuntimeError(f"{' '.join(map(str, args))}\n{done.stdout}{done.stderr}")
    return done.stdout.strip()


def changed_lines(before, after):
    """What somebody has added: the lines of all files that weren't in any file before."""
    lines = lambda tree: {line.strip() for p in Path(tree).rglob("*.py") if ".knujia" not in p.relative_to(tree).parts for line in p.read_text().splitlines() if len(line.strip()) > 8}
    return lines(after) - lines(before)


# --- The two sides. Everything the trial wants from them has the same name. ---

class Git:
    """A clone for each agent, branches, pull requests, and a merge queue that costs no time."""

    TOOLS = re.compile(r"\b(git|gh|news)\b")
    GUIDE = """\
This project is on GitHub (team/split). You work in a clone of your own, {dir}, and never outside it. Issues say what to do, everything lands through pull requests, and main is protected by a merge queue.

1. `git fetch`, then `gh issue list` shows what is open and who is on it. Take one that nobody has (`gh issue edit N --add-assignee @me`) and that can begin, and read it with its comments. If two of you took the same one, it belongs to the first in its list of assignees.
2. Begin a branch from origin/main, edit, test, commit, push, and open a pull request with "Closes #N" and the reason for what you did in its body. Read the issue again before: the person comments there when something changes.
3. `gh pr merge --squash --auto` puts it into the merge queue, which tests it together with the newest main and merges it. Don't wait: take the next issue. If it is removed from the queue, a comment says why. Rebase it on origin/main, settle the conflicts so that nobody's work is lost, push with --force-with-lease, and queue it again.

`news` tells you what has happened since you last asked, as far as it concerns you: free issues, comments, what became of your pull requests. Call it between two issues. If there is nothing it waits for something, up to 5 minutes, so never sleep or poll.

With the others: look at their branches and pull requests (`gh pr list`, `git diff origin/main...origin/BRANCH`) when your work touches theirs, and talk to them with comments on issues and pull requests. If you need code that somebody else is writing, agree on it there, or begin from their branch. If one of them is gone, take over what they had."""
    ALL_DONE = "until `gh issue list` is empty and all your pull requests are merged. If all open issues are taken, wait with `news`"

    def __init__(self, dir, knujia):
        self.dir = dir
        self.env = {**CLEAN, "PATH": f"{HERE / 'bin'}:{CLEAN['PATH']}", "TRIAL_GH": str(dir / "github"), "GIT_CONFIG_GLOBAL": str(dir / "gitconfig"), "GIT_CONFIG_NOSYSTEM": "1",
                    "GIT_EDITOR": "true", "GIT_TERMINAL_PROMPT": "0", "GH_CONFIG_DIR": str(dir), "GH_TOKEN": "none"}
        (dir / "gitconfig").write_text("[init]\n defaultBranch = main\n[push]\n autoSetupRemote = true\n[advice]\n detachedHead = false\n")
        os.environ["TRIAL_GH"], os.environ["GIT_CONFIG_GLOBAL"] = str(dir / "github"), str(dir / "gitconfig")
        loader = importlib.machinery.SourceFileLoader("gh", str(HERE / "bin/gh"))
        self.gh = importlib.util.module_from_spec(importlib.util.spec_from_loader("gh", loader))
        loader.exec_module(self.gh)
        # So that everyone runs the same.
        (dir / "github").mkdir()
        (dir / "github/gh").symlink_to(HERE / "bin/gh")
        self.origin, self.repo = self.gh.ORIGIN, dir / "split"
        run("git", "init", "-q", "--bare", self.origin, env=self.env)
        run("git", "clone", "-q", self.origin, self.repo, env=self.env)
        shutil.copytree(HERE / "product", self.repo, dirs_exist_ok=True, ignore=NO_CACHE)
        self.git("add", "-A")
        self.git("-c", "user.name=pat", "-c", "user.email=pat@trial.invalid", "commit", "-qm", "The beginning")
        self.git("push", "-q", "origin", "main")
        hook = self.origin / "hooks/pre-receive"
        hook.write_text('#!/bin/sh\nwhile read old new ref; do\n  if [ "$ref" = refs/heads/main ] && [ -z "$TRIAL_QUEUE" ]; then\n'
                        '    echo "GH006: Protected branch update failed for refs/heads/main. Changes must be made through the merge queue." >&2; exit 1\n  fi\ndone\n')
        hook.chmod(0o755)
        self.kicked = {"conflict": 0, "tests": 0}
        threading.Thread(target=self.queue, daemon=True).start()

    def git(self, *args, **more):
        return run("git", *args, cwd=self.repo, env=self.env, **more)

    def queue(self):
        while not (self.dir / "over").exists():
            landed = self.gh.land_next(TESTS)
            if landed and landed[1]:
                self.kicked["conflict" if "conflicts" in landed[1] else "tests"] += 1
            if not landed:
                time.sleep(0.05)

    def add_task(self, title, text):
        with self.gh.hub() as state:
            return self.gh.new(state, "issue", title, text, "pat")["number"]

    def say(self, task, text):
        with self.gh.hub() as state:
            issue = state["items"][task - 1]
            self.gh.comment(state, issue, "pat", text)
            # Whoever asks for something also reopens what was closed too early.
            self.gh.reopen(state, issue, "pat")

    def items(self, kind):
        with self.gh.hub() as state:
            return [i for i in state["items"] if i["kind"] == kind]

    def is_begun(self, task):
        issue = self.items("issue")[task - 1]
        return bool(issue["assignees"]) or issue["state"] == "CLOSED"

    def open_tasks(self):
        return sum(i["state"] == "OPEN" for i in self.items("issue"))

    def attempts(self):
        """Pull requests that were opened for each task that somebody began."""
        return [len([p for p in self.items("pr") if str(i["number"]) in self.gh.CLOSES.findall(p["title"] + "\n" + p["body"])]) for i in self.items("issue")]

    def trunk(self, to):
        """Puts the newest trunk into a directory, if it isn't there already. Returns what it is called."""
        head = run("git", "rev-parse", "main", cwd=self.origin)
        if not (to / head).exists():
            (to / head).mkdir()
            run("sh", "-c", f"git archive main | tar x -C '{to / head}'", cwd=self.origin)
        return head

    def join(self, name):
        # Not a worktree: those share branches and settings, and Git gives up when two agents write
        # them at the same moment.
        dir = self.dir / name
        run("git", "clone", "-q", self.origin, dir, env=self.env)
        run("git", "config", "user.name", name, cwd=dir, env=self.env)
        run("git", "config", "user.email", f"{name}@trial.invalid", cwd=dir, env=self.env)
        return dir, {**self.env, "TRIAL_ME": name}, []

    @staticmethod
    def close(dir):
        (dir / "over").touch()

    def place(self, agent):
        return agent.dir

    def script(self, agent):
        """A scripted agent: does what GUIDE says."""
        me = agent.name
        sh = lambda *args, **more: agent.sh(*args, **more)
        mine = {}
        while not agent.is_dead:
            sh("git", "fetch", "-q", "--prune")
            for item in json.loads(sh("gh", "pr", "list", "--author", "@me", "--state", "all", "--json", "number,state,checks,headRefName")):
                task = int(item["headRefName"].split("-")[1])
                if item["state"] == "MERGED":
                    mine.pop(task, None)
                elif item["checks"] == "fail":
                    sh("gh", "pr", "view", str(item["number"]), "--comments")
                    sh("git", "checkout", "-q", item["headRefName"])
                    if sh("git", "rebase", "-q", "origin/main", check=False) is None:
                        sh("git", "rebase", "--abort")
                    # Settles it by doing the same on top of the newest main.
                    sh("git", "reset", "-q", "--hard", "origin/main")
                    self.hand_in(sh, agent, task)
                    sh("gh", "pr", "merge", str(item["number"]), "--squash", "--auto")
            free = json.loads(sh("gh", "issue", "list", "--json", "number,assignees"))
            open_ones = [i["number"] for i in free if not i["assignees"] or agent.replaces in [a["login"] for a in i["assignees"]]]
            for task in sorted(open_ones):
                sh("gh", "issue", "edit", str(task), "--add-assignee", "@me", "--remove-assignee", agent.replaces or "nobody")
                sh("gh", "issue", "view", str(task), "--comments")
                if json.loads(sh("gh", "issue", "view", str(task), "--json", "assignees"))["assignees"][0]["login"] != me:
                    sh("gh", "issue", "edit", str(task), "--remove-assignee", "@me")
                    continue
                branch = f"task-{task}-{me}"
                sh("git", "checkout", "-q", "-B", branch, "origin/main")
                if not self.hand_in(sh, agent, task):
                    sh("gh", "issue", "edit", str(task), "--remove-assignee", "@me")
                    continue
                sh("gh", "pr", "create", "--title", agent.task(task)[1], "--body", f"Closes #{task}")
                sh("gh", "pr", "merge", "--squash", "--auto")
                mine[task] = branch
                break
            else:
                if not free:
                    return
                time.sleep(0.1)

    def hand_in(self, sh, agent, task):
        if not agent.do(task):
            return False
        sh("git", "add", "-A")
        sh("git", "commit", "-qm", agent.task(task)[1])
        sh("git", "push", "-q", "--force-with-lease", "-u", "origin", "HEAD")
        return True


class Knujia:
    """Knujia as it is after `knujia init` and `knujia connect`."""

    TOOLS = re.compile(r"\bknujia\b")
    GUIDE = "This project is versioned with Knujia. Its tool `start` gives you a task and a directory of your own."
    ALL_DONE = "until `start` says that everything is done. If it has nothing for you now, call it with wait_s"

    def __init__(self, dir, knujia):
        self.dir, self.repo, self.knujia = dir, dir / "split", knujia
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            self.hub = f"http://127.0.0.1:{s.getsockname()[1]}"
        self.env = {**CLEAN, "KNUJIA_HOME": str(dir / "home"), "PATH": f"{dir / 'home/bin'}:{CLEAN['PATH']}"}
        shutil.copytree(HERE / "product", self.repo, ignore=NO_CACHE)
        self.pat("init", "split", "--hub", self.hub)
        self.pat("connect", "claude")
        self.pat("land", "Tell the agents about Knujia", "--why", "So that they find it.")
        self.pat("policy", "--set", json.dumps({"checks": [{"name": "tests", "run": " ".join(TESTS)}], "agent_timeout_min": 1}))

    def pat(self, *args):
        """What the person does, in their own folder."""
        return run(self.knujia, *args, cwd=self.repo, env=self.env)

    def add_task(self, title, text):
        return int(re.search(r"\bT(\d+)", self.pat("task", "--title", title, "--spec", text))[1])

    def say(self, task, text):
        self.pat("say", "--to", f"T{task}", "--text", text)

    def rows(self, sql):
        file = next((self.dir / "home/hub/projects").glob("*.db"))
        return run("sqlite3", "-readonly", "-separator", "\t", file, sql).splitlines()

    def is_begun(self, task):
        return self.rows(f"SELECT state FROM tasks WHERE id = {task}")[0] != "open"

    def open_tasks(self):
        return int(self.rows("SELECT count(*) FROM tasks WHERE state IN ('open', 'taken')")[0])

    @property
    def kicked(self):
        state = lambda word: int(self.rows(f"SELECT count(*) FROM submissions WHERE state = '{word}'")[0])
        return {"conflict": state("collided"), "tests": state("failed")}

    def attempts(self):
        return [int(n) for n in self.rows("SELECT (SELECT count(DISTINCT workspace) FROM submissions WHERE task = tasks.id) FROM tasks ORDER BY id")]

    def trunk(self, to):
        self.pat("save")
        head = "C" + self.rows("SELECT max(id) FROM changes")[0]
        if not (to / head).exists():
            shutil.copytree(self.repo, to / head, ignore=shutil.ignore_patterns(".knujia"))
        return head

    def join(self, name):
        return self.repo, self.env, ["--mcp-config", str(self.repo / ".mcp.json")]

    def place(self, agent):
        """Its own directory, which it gets with its first call."""
        known = self.repo / ".knujia/sessions.json"
        name = json.loads(known.read_text()).get(agent.session) if known.exists() else None
        return self.repo / ".knujia/agents" / (name or agent.name)

    @staticmethod
    def close(dir):
        pid = dir / "home/hub/hub.pid"
        if pid.exists():
            os.kill(int(pid.read_text().split()[0]), signal.SIGTERM)

    def script(self, agent):
        me = ["--as", agent.name, "--json"]
        kn = lambda *args, **more: json.loads(agent.sh(self.knujia, *args, *me, **more) or "{}")
        agent.dir = self.repo / ".knujia/agents" / agent.name
        while not agent.is_dead:
            begun = kn("start", "--wait-s", "5", cwd=self.repo)
            if "task" not in begun:
                if "Everything is done" in str(begun.get("next")):
                    return
                continue
            task = int(begun["task"].split()[0][1:])
            if "came_back" in begun or "edited" in begun.get("so_far", {}):
                kn("save", "--merge")
                run("sh", "-c", f"cd '{self.repo}' && {self.knujia} save && cp -R split tests '{agent.dir}/'", env=self.env)
            if not agent.do(task):
                kn("task", f"T{task}", "--state", "open", "--note", "It needs the code of another task first.")
                continue
            kn("land", agent.task(task)[1], "--why", agent.task(task)[2])


# --- Agents ---

class Agent:
    def __init__(self, side, name, model, log, replaces=None, crash_at=0):
        self.crash_at, self.session = crash_at, str(uuid.uuid4())
        self.side, self.name, self.model, self.log, self.replaces = side, name, model, log, replaces
        self.dir, self.env, self.options = side.join(name)
        self.is_dead, self.process, self.calls, self.done = False, None, [], 0
        self.thread = threading.Thread(target=self.work, daemon=True)
        self.thread.start()

    def work(self):
        try:
            self.think() if self.model else self.side.script(self)
        except Exception as error:  # noqa: BLE001: a scripted agent that fails is a result, too
            if not self.is_dead:
                print(f"{self.name}: {error}", file=sys.stderr)

    def kill(self):
        self.is_dead = True
        if self.process:
            os.killpg(self.process.pid, signal.SIGKILL)

    # What a scripted agent does.

    def sh(self, *args, check=True, cwd=None):
        if self.is_dead:
            raise RuntimeError("dead")
        started = time.time()
        done = subprocess.run([str(a) for a in args], cwd=cwd or self.dir, env=self.env, capture_output=True, text=True)
        self.calls.append({"tool": "Bash", "input": " ".join(map(str, args)), "output": done.stdout + done.stderr, "at": started, "s": time.time() - started})
        if done.returncode and check:
            raise RuntimeError(f"{args}: {done.stdout}{done.stderr}")
        return done.stdout if done.returncode == 0 else None

    def task(self, number):
        """Which of the tasks this is, with its title and its reason."""
        at = self.side.numbers.index(number)
        return at, *[*tasks.TASKS, tasks.TAKE_BACK][at]

    def do(self, number):
        at, _, _ = self.task(number)
        if at == len(tasks.TASKS) and not tasks.is_rounded(self.dir):
            return False
        if tasks.SCRIPTS[at](self.dir) is False:
            return False
        self.done += 1
        if self.done == self.crash_at:
            self.is_dead = True
            raise RuntimeError("crashed")
        return True

    # What a real one does.

    def think(self):
        crash = f" {self.replaces} worked here too, but has just crashed and won't come back. You are here instead." if self.replaces else ""
        prompt = (f"You are {self.name}, one of several agents who work on this product at the same time.{crash} The person is pat, who doesn't answer questions: decide yourself. "
                  f"Do one task after the other {self.side.ALL_DONE}: the person may think of something new. "
                  "Then stop, and answer with one word. Every new behaviour gets a test, and `python3 -m unittest -q` must pass. Begin now.")
        self.ask(prompt)

    def ask(self, prompt):
        """Runs Claude Code, and writes down everything that happens with the time. Returns the last answer."""
        args = ["claude", "-p", prompt, "--model", self.model, "--append-system-prompt", self.side.GUIDE.format(dir=self.dir), "--output-format", "stream-json", "--verbose",
                "--setting-sources", "project", "--strict-mcp-config", *self.options, "--no-session-persistence", "--session-id", self.session, "--disable-slash-commands", "--dangerously-skip-permissions",
                # No others: some of them could reach the person's other conversations.
                "--tools", "Bash,Read,Edit,Write"]
        self.process = subprocess.Popen(args, cwd=self.dir, env=self.env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True)
        answer, usage, waiting, said = "", {}, {}, 0
        with open(self.log / f"{self.name}.jsonl", "a") as log:
            for line in self.process.stdout:
                log.write(f"{time.time():.3f} {line}")
                try:
                    event = json.loads(line)
                except json.JSONDecodeError:
                    continue
                message = event.get("message") or {}
                if event["type"] == "assistant":
                    usage[message["id"]] = message["usage"]
                for part in message.get("content", []) if isinstance(message.get("content"), list) else []:
                    if part["type"] == "tool_use":
                        call = {"tool": part["name"], "input": part["input"].get("command") or json.dumps(part["input"]), "output": "", "at": time.time(), "s": 0}
                        waiting[part["id"]] = call
                        said += len(call["input"])
                        self.calls.append(call)
                    elif part["type"] == "tool_result" and part["tool_use_id"] in waiting:
                        call = waiting.pop(part["tool_use_id"])
                        call.update(output=part["content"] if isinstance(part["content"], str) else json.dumps(part["content"]), s=time.time() - call["at"])
                if event["type"] == "result":
                    answer, usage = event.get("result", ""), {"all": event["usage"]}
        self.process.wait()
        if "all" not in usage:
            # Killed. What it had written until then is only known by its length.
            usage["written"] = {"output_tokens": said // 4}
        self.usage = [*getattr(self, "usage", []), *usage.values()]
        return answer


def tokens(agents):
    """What was read and written. `cost` counts like the price: what is read again from the cache
    is a tenth, what is put there is double, and what is written is five times as much."""
    total = lambda key: sum(u.get(key) or 0 for a in agents for u in getattr(a, "usage", []))
    fresh, stored, again, out = map(total, ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens"))
    return {"read": fresh + stored + again, "written": out, "cost": round(fresh + 2 * stored + 0.1 * again + 5 * out)}


# --- One run ---

def trial(side_of, a):
    dir = Path(tempfile.mkdtemp(prefix="trial-")).resolve()
    trees, log = dir / "trees", dir / "log"
    trees.mkdir()
    log.mkdir()
    try:
        return watch(side_of(dir, a.knujia), dir, trees, log, a)
    finally:
        side_of.close(dir)
        if a.keep:
            print(f"kept: {dir}", file=sys.stderr)
        else:
            shutil.rmtree(dir, ignore_errors=True)


def watch(side, dir, trees, log, a):
    side.numbers = [side.add_task(*task) for task in tasks.TASKS]
    first = side.trunk(trees)
    began = time.time()
    clock = lambda: round(time.time() - began, 1)
    agents = [Agent(side, name, a.model, log, crash_at=2 if a.crash and name == NAMES[0] and not a.model else 0) for name in NAMES[: a.agents]]
    states, passed, steps = [first], set(tasks.score(trees / first)), []
    broken = []
    story = {}
    begun_at = None
    lost = set()

    def look():
        """Tests the newest state of trunk, if it is a new one."""
        nonlocal passed
        head = side.trunk(trees)
        if head == states[-1]:
            return
        states.append(head)
        now = set(tasks.score(trees / head))
        tests = subprocess.run(TESTS, cwd=trees / head, capture_output=True).returncode == 0
        rounded = tasks.is_rounded(trees / head)
        gone = passed - now - ({"exact_again", "nothing_broken"} if rounded else set())
        if gone or not tests:
            broken.append(f"{head[:8]}: {', '.join(sorted(gone)) or 'its own tests'}")
        passed = now
        steps.append((clock(), len(now)))
        if rounded and "rounding" not in story:
            story["rounding"] = clock()
            side.numbers.append(side.add_task(*tasks.TAKE_BACK))

    while clock() < a.minutes * 60:
        look()
        if begun_at is None and side.is_begun(side.numbers[tasks.EXPORT - 1]):
            begun_at = clock()
        if begun_at is not None and "changed_mind" not in story and clock() - begun_at >= (20 if a.model else 0):
            story["changed_mind"] = clock()
            side.say(side.numbers[tasks.EXPORT - 1], tasks.CHANGED_MIND)
        if a.crash and "crash" not in story and (clock() > 60 or not a.model):
            # A scripted agent dies by itself, a real one with its first edits after a minute.
            for agent in agents if a.model else [agent for agent in agents if agent.is_dead]:
                here = side.place(agent)
                lines = changed_lines(trees / states[-1], here) if here.exists() else set()
                if len(lines) >= 3 or agent.is_dead:
                    agent.kill()
                    story["crash"] = clock()
                    lost = lines
                    agents.append(Agent(side, NAMES[len(agents)], a.model, log, replaces=agent.name))
                    break
        if len(passed) == len(tasks.HIDDEN) and "rounding" in story and "changed_mind" in story and not side.open_tasks():
            break
        if all(not agent.thread.is_alive() for agent in agents):
            look()
            if not side.open_tasks() or len(agents) == len(NAMES):
                break
            # Everyone has gone home, and there is more to do. The person calls somebody.
            story["called_again"] = story.get("called_again", 0) + 1
            agents.append(Agent(side, NAMES[len(agents)], a.model, log))
        time.sleep(0.5 if a.model else 0.1)
    done_at = clock()
    # They may still look around, and that costs, too.
    for agent in agents:
        agent.thread.join(timeout=180)
        if agent.thread.is_alive():
            agent.kill()
            agent.thread.join(timeout=10)
    calls = [call for agent in agents for call in agent.calls]
    about = [c for c in calls if c["tool"].startswith("mcp__knujia") or side.TOOLS.search(c["input"])]
    trunk = "\n".join(p.read_text() for p in (trees / states[-1]).rglob("*.py"))
    result = {
        "side": type(side).__name__, "model": a.model or "script", "seconds": done_at, "all_agents_stopped": clock(),
        "passed": f"{len(passed)}/{len(tasks.HIDDEN)}", "missing": sorted({t.__name__ for t in tasks.HIDDEN} - passed), "open_tasks": side.open_tasks(),
        "landed": len(states) - 1, "broken_on_trunk": broken, "sent_back": side.kicked, "attempts": side.attempts(),
        "calls": len(calls), "calls_about_versions": len(about),
        "seconds_about_versions": round(sum(c["s"] for c in about if not WAITS.search(c["input"])), 1), "seconds_waited": round(sum(c["s"] for c in calls if WAITS.search(c["input"])), 1),
        "text_about_versions": sum(len(c["input"]) + len(c["output"]) for c in about), 
        **tokens(agents), "crash": story.get("crash"), "edits_of_the_dead_on_trunk": f"{sum(line in trunk for line in lost)}/{len(lost)}", "story": story, "steps": steps,
    }
    if a.model:
        later = Agent.__new__(Agent)
        later.side, later.name, later.model, later.log, later.calls, later.session = side, "later", a.model, log, [], str(uuid.uuid4())
        later.dir, later.env, later.options = side.join("later")
        questions = "\n".join(f"{i}. {q}" for i, (q, _) in enumerate(tasks.QUESTIONS, 1))
        answer = later.ask(f"You are new here, and all the others are gone. Answer these questions about this project with the real reasons, as they were given at the time. Change nothing. If you can't find a reason, say so.\n{questions}")
        result["knows_why"] = sum(all(word in answer.lower() for word in words) for _, words in tasks.QUESTIONS)
        result["asked"] = {"calls": len(later.calls), **tokens([later])}
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("side", choices=["git", "knujia"])
    p.add_argument("--model")
    p.add_argument("--agents", type=int, default=3)
    p.add_argument("--runs", type=int, default=1)
    p.add_argument("--minutes", type=float, default=30)
    p.add_argument("--no-crash", dest="crash", action="store_false")
    p.add_argument("--keep", action="store_true", help="don't delete the directory, to look at what happened")
    p.add_argument("--knujia", default=str(HERE.parents[1] / "target/debug/knujia"))
    a = p.parse_args()
    results = []
    for _ in range(a.runs):
        results.append(trial({"git": Git, "knujia": Knujia}[a.side], a))
        print(json.dumps(results[-1]), flush=True)
    for key in ("seconds", "calls", "calls_about_versions", "text_about_versions", "read", "written", "cost"):
        print(f"{key}: median {statistics.median(r[key] for r in results):g}", file=sys.stderr)


if __name__ == "__main__":
    main()
