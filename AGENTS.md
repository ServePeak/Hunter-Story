# HunterStory — agent workflow

## Branch paradigm (owner directive, 2026-12-13)

- **Never commit directly to `main`/`master`.** All work goes on a
  feature branch (e.g. `feature/<topic>`), pushed to origin.
- Merge into `master` **only when the owner explicitly says
  "merge"** (e.g. "merge into main"). A finished feature/branch or
  green CI is NOT permission to merge.
- **Always squash-merge** into `master` — never merge commits or
  rebase-and-merge (keeps master history one commit per feature).
  Local equivalent: `git checkout master && git merge --squash
  <branch> && git commit ... && git push`, then delete the branch.
- Current feature branch: `feature/save-transfer-drive-cloud`
  (everything since `edd3fa1`: save transfer HS1/file + Google
  Drive appDataFolder cloud, platform client IDs, bundle rename,
  pre-commit hook, clippy/rfd CI fixes). Awaiting owner merge word.
- Pre-commit: `git config core.hooksPath .githooks` once per clone
  (hook mirrors CI: fmt + clippy + tests).
