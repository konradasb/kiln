# 0183: Separate instructions for agents

**Context.** `CLAUDE.md`, to which `AGENTS.md` was a link, applied to the agent of everyone who
cloned the repository. It told agents never to ask, to commit and push without asking, to use the
private lab host, and to track work with `bd`, which contributors do not have. The hooks of three
agent programs also called `bd`. The code standard was part of the same file, so `CONTRIBUTING.md`
referred people to the instructions of an agent.

**Choice.**

- **`AGENTS.md` is for every agent.** It has less than 100 lines: the limits, the commands with
  their duration, a map of the repository, and the rules that are easy to miss.
- **`docs/code-standard.md` is for people and agents.** `CLAUDE.md` imports both files, so Claude
  Code has the standard in every context.
- **`CLAUDE.local.md` has the rules of the maintainer:** autonomy, `bd` and the lab host. Git
  ignores this file, the directories with the settings and hooks of agent programs, and the notes on
  the private hosts.

**Cost.** A second machine of the maintainer needs a copy of these files.

**Rejected.** *Conditions in one file, such as "if you are the maintainer".* An agent cannot verify
the condition, and one misunderstanding is a push to `main`.
