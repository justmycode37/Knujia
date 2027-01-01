# Checks and walls

On whose computer a project's commands run, in what, and what they can't reach: the crate `checks`, `hub/computers.rs`, which shares them out, and `client/checks.rs`, which asks for them.
Who is tested with whom, and who is blamed, is in [landing.md](landing.md).

## Whose computer

The hub runs no check itself.
Every computer with a folder of the project asks what to do (`checks/runner.rs`, `client/checks.rs`), says with that what it is at, and hears what to begin and to end (`computers.rs`).
Nothing is written down about who runs what, so a lost answer, a closed laptop and a hub that begins again all come right with the next question.

- **A submission is of exactly one person**: the one in whose agent's directory its files were put together.
  That is whoever handed it in, or the last reviewer whose repair became part of it.
  It runs on that person's computers, first the one where that agent works, and its author hears in one sentence if it has to wait for them.
  That directory has had all of its files, so nothing runs on a computer that it wasn't on already, with fewer walls.
- **Only what the same person has in line is tried together**, and a step on top of somebody else's repair waits until that has landed.
- **Trunk** is on everybody's computer, and runs there when their own work needs to know something about it.
  By itself it runs only where the project's owner is, and so does what comes from Git, as anybody in it can put a program there.
- **Work that no computer can say anything about now**, because trunk fails there too or its disk is full, doesn't stand in line, so nobody waits for it.
- **A result** is said until the hub has it, and the number of the job keeps it from counting twice.
  What a computer says is believed if it was asked for exactly that, and the change says whose it was.

**A hub elsewhere** chooses what runs here, and could lie about whose work it is for.
So each command of its checks waits for one yes of this computer's person, to exactly these words, which an agent without walls could say too: this is against mistakes, not lies.
It is asked for work only within a week after something was handed in or reviewed here, or its person typed `knujia` in the folder (`client/checks.rs`).
Asking doesn't wake it up, and it stays awake while a computer runs something for it.

## A place to run in

A check sees its snapshot, and beside it only what the last check on trunk has left that passed in the same place: installs, build caches, downloads (`checks/slots.rs`).
It works in a copy that shares its contents with the original, and that copy is kept only when its snapshot becomes trunk.

- **What fails or never lands leaves nothing**, or it would decide over everybody's next check.
- **Once a day a check begins with nothing.**
  What has landed may leave something too: a test that plants a file there would make all later ones pass, and an install that nobody asks for any more would hide that a fresh copy doesn't work.
  If that check fails, the second try has everything again, nobody is blamed, and finding out why becomes a task.
- **Checks of the same snapshot** that run one after the other share a copy.
- **Where the disk can't make such copies** (ext4), the check gets the original itself, and if it fails or is stopped, nothing is left and the next one builds everything anew.

Checks leave 2 GB of the disk free, or a twentieth of a small one.

**A full disk, no memory, or walls that don't stand say nothing about the work.**
So nothing is written down, that computer gets nothing for a while, longer each time, and the person hears it in one sentence (`trouble` in `hub/computers.rs`).

## Processes

**A signal goes only to the process that was asked for**, never to whoever got its number since.
The walls mark whose a process is, so whatever is left when a check ends is found by that, and killed.
Linux has pidfds for the signal, macOS audit tokens.
Only on a macOS so old that it takes no signal by audit token could a process that ends in the last microseconds be mistaken for the next one with its number.

Of the processes that the person may still have, half stay theirs, whatever a check starts.

## The walls

Seatbelt on macOS, Landlock and seccomp on Linux (`checks/sandbox.rs`).
Without them nothing runs.
What is behind them reads the system and the person's tools, and writes to its own directory.
Closed are the person's home, the hub's data, agents' directories, what others left in temporary places, the system's logs, terminals and disks.

**The hub's port** nobody behind the walls can listen on, not even while no hub runs there, because whoever asks the hub would send them a token.
Nor can they connect to it: a browser sends the site's cookie to every port of this computer, and a check with that could read all projects.
On Linux both hold from 6.7.

**Nothing secret stands in an environment or a command line**, because on macOS checks can read those of the person's other programs.
The password of a mirror's address goes to Git's own store, a login code is typed in, and the hub drops what it doesn't need of its environment when it begins.
So whoever signs Git in with a variable such as `GH_TOKEN` has to do it in another way.
The one exception is a proxy whose address has a password in it, because every check needs that itself.

### macOS

The profile names what is allowed, and everything else is refused.
That matters most for services, which run outside of the walls and do things for whoever asks, such as starting apps or erasing a disk.
Some dozen are left that compilers, tests and browsers need.
Before you add one, find out what it does for others.

- **Not there:** the simulator, the clipboard, the keychain, Shortcuts, the graphics card, and WebKit, whose parts the system would start outside.
- **There:** building with Xcode, also for the simulator, and Chrome, Chromium and Firefox without a window.
- **Certificates:** whoever would ask the keychain which are good gets the system's file of them (`SSL_CERT_FILE`); a company's own the person has to name there.
- **Finding out what is missing:** macOS doesn't log a refused service.
  The one who asked does, as `failed to do a bootstrap look-up` of `com.apple.xpc`.

**Chrome needs the window server**, and there macOS lets everything that a terminal has started see the screen, hear the keyboard and type, if the person has allowed the terminal that.
So whoever gets the window server starts without these rights (`give_up_rights`).
Without them macOS would also ask the person again before anybody gets into their Documents, Desktop or Downloads, so a hub whose own home lies in one of these has checks without a browser.

### Linux

There are no terminals, because the person's lie where new ones would: `script`, `tmux` and tests with a pty fail.
`/dev/shm` is closed: Python's locks between processes don't work, and Chrome needs `--disable-dev-shm-usage`.

## What stays open

- **The network**, so a check can send away the code it runs on.
- **Whether a file exists**, though not what is in it.
  On macOS also where: files have numbers, and the system gives the path of each, except in the folders for which it asks the person.
- **Memory that others share** by a number or a name: a test with PostgreSQL needs the same.
- **On macOS**, the arguments and variables of the person's other programs, and how many windows are open and of which programs.
- **On Linux before 6.12**, signals to the person's other programs, and before Landlock's version 9 the sockets that are files, such as Docker's.
- **On any Linux**, the mode, owner and times of the person's files, which can be changed, though nothing is read by that, and the names of what changes in a directory that somebody watches (inotify).
- **Another account on the same computer** could listen on the hub's port while no hub runs, and would get the site's cookie.
