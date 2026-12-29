# AGENTS.md

## Website copy

The project page is `https://archplusplus.com/bimmux/`. Its source is not in this repository: it lives in
the maintainer's `archplusplus` repository, checked out next to this one.

Before changing the page, or suggesting text for it, read `../archplusplus/AGENTS/site-style.md`
(in Russian). From a git worktree, resolve that path from the main checkout: the first line of `git worktree list`.

If you cannot open that file, follow the short version:

- Write for architects and BIM managers. Say what the tool does for them, in short plain sentences.
- No lists of programming languages, frameworks or libraries.
- No program version numbers. Link to `https://github.com/mytischi/bimmux/releases/latest`.
- No middle dots as separators and no unexplained internal terms. One exception: the page must say
  "agent-first CLI", the main principle of bimmux.
- End the list of supported apps with "and other software": the list keeps growing.
- A new release alone is not a reason to edit the page. Release notes belong in GitHub Releases.
- Show the maintainer a local preview and get approval before publishing.

The same rules apply to `README.md`, the first page visitors see on GitHub. Keep it short, say what becomes easier,
and be exact about which sources give native Revit elements and which give shapes.
Technical details go to `docs/commands.md` (commands), `docs/development.md` (architecture, build) and the agent skill.

## Pull requests

Every PR into `main` from a branch of this repository is reviewed automatically by a separate agent.

- Do not merge your own PR. After the review and CI pass, the reviewer leaves a short summary and merge
  recommendation, and the maintainer merges the PR.
- If the reviewer sends findings, fix them on the same branch and push. The push starts a new review.
  If a finding is wrong, explain why in the PR.
- Drafts are not reviewed. Mark the PR ready when it is finished.

## Modeling guides

- `docs/building-modeling-workflow.md`: how to model a building and transfer it to Revit. Read it before such a task.
- `docs/agent-cad-guideline.md`: the contract for single elements.

Add a rule when a mistake cost real rework, and remove it when `bimmux` starts to prevent that mistake.
This repository is public: no names of clients, projects or people in docs, examples, tests or commit messages.

## Agent skill

`skill/SKILL.md` is the source for `https://archplusplus.com/bimmux/skill.md`. The site copy does not update itself.

- When CLI commands or options change, update `skill/SKILL.md` in the same change.
- After a release, run `node apps/landing/scripts/sync_skills.mjs` in `../archplusplus` and tell the maintainer
  that the site copy needs publishing.

## Revit add-in prompts

On the maintainer's computers, approve Revit's add-in security prompts yourself: press "Always load" («Всегда загружать»)
in the unsigned add-in window («Безопасность — Надстройка без подписи»), for any add-in, without asking.
This is the maintainer's standing permission and it overrides `docs/building-modeling-workflow.md`.
Afterwards, name the approved add-in in the report. It covers only add-in loading, not other Revit dialogs.

## GitHub Issues

Track non-trivial bugs, regressions, and multi-thread tasks in GitHub Issues (`mytischi/bimmux`), and link any issue
you file or work on to the current T3 Code thread so it stays visible beside the thread.

### When to file

- File an issue when you find a real bug (especially one discovered while working on another task) or start work
  that spans more than one thread. Add `agent-found` when you spot a side bug during unrelated work.
- Do not file issues for trivial one-turn edits (typos, minor formatting, quick local tweaks).
- Reference `#<number>` in commits and PRs (`Fixes #<number>` when closing).

### Public repository privacy rule (mandatory)

This repository and its GitHub Issues are **public**. Never put any sensitive or project-specific information
from real Revit projects into issue titles, bodies, comments, code blocks, logs, or attachments:

- No real project, building, site, client, company, or person names, and no street addresses or coordinates.
- No local or network paths, server addresses, or usernames that reveal projects or infrastructure
  (for example `RSN://...`, `\\server\...`, `C:\Users\<name>\...`, or real project folder names).
- No real Revit file names, family/type names, shared parameter values, sheet/view/schedule names, element IDs
  or GUIDs tied to a real model, screenshots of real projects, or unredacted logs/JSON/IFC dumps.

Always generalize and sanitize before writing: describe the underlying API/geometry behavior with a minimal
synthetic example (e.g. `sample.rvt`, `Level 1`, `Basic Wall 200mm`, `Family_A`). If a bug cannot be explained
without exposing real project data, **do not create or comment on a GitHub Issue** — keep the details in the
private thread and ask the maintainer how to proceed.

### Issue format

Keep each issue short and structured (see `.github/ISSUE_TEMPLATE/`):

1. **Problem / Goal** — 1–2 sentences on what is broken or needed.
2. **Minimal synthetic repro** — exact command/input using generic names, plus expected vs actual behavior.
3. **Affected area** — relevant command, adapter, or source file(s), and matching labels (`bug` / `enhancement`,
   plus `area: cli` / `area: revit-addin` / `area: importers` / `area: cockpit` and `agent-found` if applicable).
4. **Verification** — how to confirm the fix works.
