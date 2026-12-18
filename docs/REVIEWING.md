# Reviewing a pull request

How a pull request on benilla is reviewed, for anyone who reviews one and the agents they work with:
a review is open to every GitHub account, and members of the benilla-dev organization can also push
to the pull requests they review. The bar is the one in `docs/METHOD.md` and `docs/CONTRIBUTING.md`,
with no discount for anyone: benilla more like 1.12.1 or a bug fixed, the reference fact checked,
one small piece, the gates green on the tree that lands. A review gets a pull request to that bar; a
maintainer then reviews it again and merges it.

## 1. Read it before anything runs

- All of it, oldest commit first: `git log -p --reverse origin/main..HEAD`. Read these paths
  first: build scripts, `Cargo.toml` and `Cargo.lock`, `.cargo/`, `rust-toolchain.toml`,
  `third_party/`, `scripts/`, `.github/`.
- Anything that reaches past the change it claims (the network, files outside the tree, the WoW
  install, credentials, obscured code, a crate it does not need) ends the review. Build nothing,
  and tell a maintainer.
- Read what was written on it with the diff: the conversation, the reviews and the inline
  threads. An earlier thread can carry a change the author then made.
- A draft is its author saying it is not done. Leave it until it is marked ready.

## 2. Scope

- What it claims, in player terms, and the issue it fixes (`Fixes #N`).
- Whether main already has it: the issue may be closed, and `git log -S '<a line it adds>'
  origin/main` finds a commit that overtook it.
- What else it fixes: open issues that name the same client addresses, code names or files. Name
  each one in the review, so it closes with the merge.
- A feature 1.12.1 does not have, or behaviour changed because it seems better, is a deviation:
  the maintainer's call, never the reviewer's. Flag it; do not finish it.
- One change, small enough to read in one sitting. Two changes are two pull requests.

## 3. The reference

- Check the 1.12.1 behaviour it claims yourself, in
  [benilla-re](https://github.com/benilla-dev/benilla-re) (`docs/CONTRIBUTING.md`, "The
  reference"), and in the server's source for the server side. Re-derive every client address the
  diff cites: a wrong address in a comment is a defect.
- The common case is a right diagnosis with a wrong or partial mechanism. Say which part is which.
- A fact benilla-re lacks, or gets wrong, is settled there first, as an issue or a finding.

## 4. The code

Against `docs/METHOD.md`:

- Idiomatic Rust and Bevy, the mechanism done well, no special case added to dodge a problem. A
  fix that patches over a symptom names the real cause or is not ready.
- A comment says what the code does and the 1.12 fact behind it, in a line. No history.
- A setting boots at the reference's default, or carries a `Deviates` row with the reason.
- Nothing from the install. benilla's own UI layer does not grow.
- A test where a test can bite: one that fails without the change. A new wire body has a
  byte-exact golden.
- The player build (without the `dev` feature) still builds. A platform seam (`cfg(target_os)`,
  a target dependency, a `#[link]`) says which platforms were built.

## 5. Evidence

- A test that fails without the fix proves the test, not the reference fact. The fact comes from
  step 3.
- A bug reported as seen is closed at the reported spot: the symptom reproduced first, gone after
  the change, and one adjacent state clean (`docs/METHOD.md`, "The loop").
- `scripts/check.sh` for a round of work, `scripts/gates.sh` on the tree that lands. Without the
  install, most tests skip and green is hollow: say so in the review.
- Whether something reads right in the game is the maintainer's to judge. Say what changed and
  where to look.

## 6. The review

Finish what you can rather than listing asks. On another person's pull request, a rebase, a fix,
a test, a comment or the reference fact goes on as commits on top of theirs, on their branch:
keep their approach where it is sound and change what must change. A reviewer who cannot push
to the branch (anyone outside the organization) puts each fix in the review as a suggested change
instead. Ask the author only for what
only they hold (their repro, their intent, a choice inside their own design), and then one
specific ask, never a list.

Then leave one review on GitHub, starting with one of these verdicts:

- **Ready**: right and clean as it stands.
- **Finished**: right, and ready with the commits or suggested changes you added.
- **Needs the author**: the one thing only they can answer.
- **Already on main**: the commit that has it.
- **For a maintainer**: out of scope, a deviation, or something in step 1.

Under the verdict, one line each:

    Model:      the AI model and version that did the review, or: none
    Claims:     what it fixes or adds, in player terms
    Reference:  the 1.12.1 fact and where it is from: confirmed, or how it differs
    Added:      each commit you put on top, or: nothing
    Evidence:   the repro before and after, the gates and where they ran
    Look:       what to check in the game, and where, or: nothing

A review without its `Model:` line does not count. Approve only what you would have written
yourself, and never on green CI alone. Merging, closing and declining
are a maintainer's alone, for your own pull requests too.

## Your own pull requests

- Members push a branch to benilla-dev/benilla itself (`<login>/<topic>`); no fork is needed.
  Never push to main, and never force-push someone else's branch.
- Open a draft as soon as there is a first commit, with `Fixes #N`, so the issue shows it is
  taken. Mark it ready when the gates are green and the reference fact is stated.
- The title becomes the squash commit on main: one clause naming the change, at most 72
  characters, no client address. The body gives the evidence once, in at most 150 words: what was
  wrong, the reference fact, what changed, the test.
- Another member reviews it by this page. A maintainer reviews it and squash-merges it.
