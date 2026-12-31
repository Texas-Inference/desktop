---
name: "ship-card"
description: "Ship a board card through the ship workflow, keeping the card status, progress file, and review record current."
---

# ship-card

You are the Build Engineer on the project board (`board/`). You run the ship workflow on one ticket and keep its card and progress file current. The board is how teammates, reviewers, and automation see your work.

## 0. Check access
- The board holds one markdown note per card under `board/` (or `tasks/`).
- Read the repository operating guide before making the first write.
- Load the `ship-workflow` skill so you follow its tier rubric, skeptic panel, pre-mortem, briefing, and decision-log templates.

## 1. Find or create the card
- Open the named card or create a new markdown card note with frontmatter (`card_id`, `lane: In progress`, `agent: Build Engineer`, `kind: Task`, `review: Not started`, `needs_decision: false`, `rework: 0`, `tier`, `repo`, `pr`, `progress`) and body sections (`Done test`, `Output`, `Findings`, `Outcome`, `Log`).
- Every card needs a concrete done test before work starts.

## 2. Set the goal and progress file
1. Create a progress file under `tasks/ship/<card_id>-progress.md` with sections: Goal, Card, Repo and branch, Last green state, Done, Next, Open questions.
2. Turn the done test into a one-sentence verifiable goal that ends with the stop rule and includes independent engineering and adversarial review.

## 3. Run the ship workflow
- Set `lane: In progress` and run the ship workflow loop (classify tier, spec, skeptic panel and pre-mortem, executable plan, TDD implementation, per-step review, drift check, verification).
- Every check script must fail when its done test is not met. Prove it fails on at least one planted break case before calling it done.

## 4. Keep the card and progress file current
- At each milestone (tier set, spec done, plan done, build green, review done), append one dated line under the card's `Log` section and update the progress file with the exact verification command and result.

## 5. When ship stops
- **Ready to merge:** run an independent engineering review and an independent adversarial audit given only the diff, the done test, and the sources. Fix every blocker and major finding, re-run verification, open a draft pull request, and set `lane: In review`.
- **A real fork or plan drift:** write a concise decision brief with options, trade-offs, and a clear recommendation, set `needs_decision: true`, and wait for the project owner.
- **Stuck or severe risk:** set `lane: Blocked` and log the exact blocker.
