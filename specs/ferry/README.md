# Ferry specs

Chinese version: [README.zh.md](README.zh.md)

The other directories under `specs/` are specs inherited from upstream Warp, kept for reference only.
Ferry's own specs live in `specs/ferry/<feature>/`. The approach follows upstream (see "Opening a
Spec PR" in upstream's `CONTRIBUTING.md`), simplified for Ferry's one-developer-plus-AI-agents workflow.

## Languages

- `product.md` and `tech.md` are written in **English** and are **authoritative**. AI agents read and
  follow these.
- `product.zh.md` and `tech.zh.md` are the Chinese copies for people to read. They say exactly the
  same thing as the English files: same sections, same invariant numbers.
- Change both in the same commit. When they disagree, the English file wins; fix the Chinese copy.
- Each file links to its counterpart in the line under its title.

## When to write one

- **New features, changes across modules or platforms, and changes to protocols, data formats or
  storage locations**: write the spec before the code. Spec and implementation can be in the same
  series of commits, but the spec lands first. Have the agent implement against the spec, then
  check the result against it (every invariant has a test or a manual check).
- **Bug fixes and small changes**: no spec needed; explain the reason in the commit message. If the
  bug shows a case the spec doesn't cover, add it to the spec.
- **Large features already built**: write the spec afterwards, as the basis for later changes (the
  specs here so far were written this way).

## What goes in it

Two files per feature (plus their Chinese copies):

- `product.md`: the behaviour from the point of view of whoever uses it (the user, a remote host, an
  API caller), without implementation details. Its core is a list of **numbered behaviour
  invariants**, each testable or manually verifiable, covering the normal path, states, inputs and
  feedback, and edge cases (empty, errors, loading, cancel, offline, permission denied, races,
  several devices, several platforms).
- `tech.md`: how it is implemented in this repository: current state (relevant files and functions),
  design (modules, new types/interfaces/state, data flow, trade-offs), and testing and validation
  (how each invariant in product.md is verified). Diagrams (Mermaid), risks and follow-ups are
  welcome.

Templates:

```markdown
# <Feature> — Product spec

Chinese version: [product.zh.md](product.zh.md)

## Overview
A paragraph or two: what it is, who it is for, what problem it solves.

## Goals / non-goals
- Goals: ...
- Non-goals: ...

## Behaviour invariants
1. ... (one verifiable behaviour)
2. ...

## Open questions
- ...
```

```markdown
# <Feature> — Tech spec

Chinese version: [tech.zh.md](tech.zh.md)

## Current state
Relevant code (`function` in `path/to/file.rs`) and current behaviour.

## Design
Modules, types, protocol/data formats, data flow, and why.

## Testing and validation
| Invariant | How it is verified |
|---|---|
| 1 | `crate::module::tests::name` |
| 2 | Manual: ... |

## Risks and follow-ups
- ...
```

## Rules

- The repository is public: no secrets, accounts, personal device names, IPs, Supabase project
  identifiers or the like in specs. Those belong in notes kept outside the repository.
- A spec describes how things **should** be. When an implementation changes behaviour, update the
  spec in the same commit. When spec and code disagree, either fix the code to match the spec or
  change the spec explicitly.
- Once an invariant number is referenced by a test or a commit, don't renumber; mark removed
  invariants "(removed)".

## Index

| Feature | Description |
|---|---|
| [ferry-remote](ferry-remote/) | Persistent remote terminal that survives disconnects (worker, daemon, transports) |
| [device-pairing](device-pairing/) | Pairing a phone with the account's computers: confirmation code, adding the key, unpairing |
| [auto-update](auto-update/) | Updating Ferry on every platform, and ferry-remote on remote hosts, from GitHub stable releases |
| [inbox](inbox/) | Files that programs on a remote host send to the user's computer: `ferry-remote send`, the queue on the host, the inbox next to the avatar |
