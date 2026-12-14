# HunterStory — agent workflow

## Branch paradigm (owner directive, 2026-12-13)

- **Never commit directly to `main`/`master`.** All work goes on a
  feature branch (e.g. `feature/<topic>`), pushed to origin.
- Merge into `master` **only when the owner explicitly says
  "merge"** (e.g. "merge into main"). A finished feature/branch or
  green CI is NOT permission to merge.
- **Branches aggregate work; squash only at release boundaries.**
  One branch per feature/theme accumulates its internal commits
  (fixes, iterations) without squashing per-fix. Squash-collapse
  happens exactly once, when the branch lands for a tagged release.
  `master` and tags move only at release points — never re-point a
  tag per fix. Local equivalent at release time: `git checkout
  master && git merge --squash <branch> && git commit ... && git
  push`, then delete the branch.
- History note (2026-12-13): per-fix squash commits on master were
  rebuilt as an aggregated six-commit history on top of v1.1.0
  (internal per-fix commits preserved; master/tags move only at
  release points). Pre-rewrite tip preserved on
  `backup/v1.1.1-pre-aggregate-2026-12-13`.
- Pre-commit: `git config core.hooksPath .githooks` once per clone
  (hook mirrors CI: fmt + clippy + tests).
