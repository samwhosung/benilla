#!/usr/bin/env bash
# The land gate chain: every gate in order, stopping at the first failure.
#
# fmt, clippy, reference, test, test-no-install, vm-parity, doc-links, message-catalog,
# pass-span-lint, player-clippy, player-tests, enforcer, enforcer-no-install, frame. A failure prints the
# gate's log tail and exits nonzero; a green run stamps the tree, which then re-greens without
# running. GATES_FORCE=1 runs the chain anyway,
# WOW_DATA picks the install (set and empty: none) and TMPDIR holds the scratch files; the script
# sets BENILLA_REQUIRE_DATA, BENILLA_ADDON_CORPUS, BENILLA_SKIP_LOG and WOW_WORLDVIEW_CHECK for
# its gates. BENILLA_RE names the benilla-re checkout the reference gate compares `reference/` with.
# `.github/workflows/ci.yml` runs the gates that need neither the install nor a display on a fork's
# pull request: a gate added here goes there too, if it can run on a bare Linux runner.
#
#   scripts/gates.sh
set -uo pipefail

# Gate the checkout $PWD is in, not this file's: a caller in one worktree may run another's copy
# by absolute path. Outside a checkout of this repo, gate this file's own checkout.
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(git rev-parse --show-toplevel 2>/dev/null || true)"
[ -n "$root" ] && [ -f "$root/scripts/gates.sh" ] || root="$here"
cd "$root" || exit 1
echo "gating: $root"

# ── Green-stamp memoization ──────────────────────────────────────────────────────────────────────
# A green run stamps target/.gates-green with the working tree's hash (untracked files included,
# through a throwaway index that leaves the real one alone), rustc's version, this script's hash,
# the install path and whether the addon corpus link is there: the data-gated tests and the
# enforcer run only where the data resolves, and the link is gitignored, so the hash misses it.
# The install is compared last: resolving it is a `cargo run`.
stamp="target/.gates-green"
corpus=""
[ -d "$root/wow-addons-vanilla" ] && corpus="+corpus"
tree_key() {
    local tmpidx t
    tmpidx="$(mktemp "${TMPDIR:-/tmp}/benilla-gates-idx.XXXXXX")" && rm -f "$tmpidx" || return 1
    t="$( (export GIT_INDEX_FILE="$tmpidx"
           git read-tree HEAD && git add -A . && git write-tree) 2>/dev/null )"
    rm -f "$tmpidx"
    [ -n "$t" ] || return 1
    printf '%s|%s|%s' "$t" "$(rustc -V 2>/dev/null)" \
        "$(shasum "$root/scripts/gates.sh" 2>/dev/null | cut -d' ' -f1)"
}
resolve_wow() { cargo run -q -p benilla-formats --example where 2>/dev/null || true; }
# A delta only under docs/, in top-level *.md files or in the issue and PR templates keeps the
# stamped verdict, since no gate reads those paths; a gate that starts to read one must narrow
# this pattern. So does a release bump beside them: a change of only `[workspace.package]
# version` in Cargo.toml and the lock's entries for the workspace's own crates (those without a
# `source`), since the version reaches only the launchers' `env!("CARGO_PKG_VERSION")`.
version_blind() { # $1 = Cargo.toml | Cargo.lock; stdin -> the file with the workspace's own versions blanked
    case "$1" in
        Cargo.toml) sed -E '/^\[workspace\.package\]/,/^\[/ s/^version = "[^"]*"$/version = ""/' ;;
        Cargo.lock) awk 'BEGIN { RS = ""; ORS = "\n\n" } /^\[\[package\]\]/ && !/\nsource = / { sub(/\nversion = "[^"]*"/, "\nversion = \"\"") } { print }' ;;
    esac
}
docs_only_delta() { # $1 = stamped tree, $2 = current tree
    git cat-file -e "$1^{tree}" 2>/dev/null && git cat-file -e "$2^{tree}" 2>/dev/null || return 1
    local paths p
    paths="$(git diff-tree -r --name-only "$1" "$2" 2>/dev/null)" || return 1
    [ -z "$(printf '%s\n' "$paths" | grep -vxE 'Cargo\.(toml|lock)' | grep -vE '^(docs/|[^/]*\.md$|\.github/(ISSUE_TEMPLATE/|pull_request_template\.md$))' || true)" ] || return 1
    for p in Cargo.toml Cargo.lock; do
        printf '%s\n' "$paths" | grep -qx "$p" || continue
        [ "$(git show "$1:$p" | version_blind "$p")" = "$(git show "$2:$p" | version_blind "$p")" ] || return 1
    done
}
key_start="$(tree_key || true)"
if [ "${GATES_FORCE:-}" != "1" ] && [ -n "$key_start" ] && [ -f "$stamp" ]; then
    old="$(cat "$stamp" 2>/dev/null)"
    old_key="${old%|*}" # tree|rustc|script — the part that must match (bar the tree, see below)
    memo=""
    if [ "$old_key" = "$key_start" ]; then
        memo="this exact tree already passed"
    elif [ "${old_key#*|}" = "${key_start#*|}" ] && docs_only_delta "${old_key%%|*}" "${key_start%%|*}"; then
        memo="this tree differs from one that passed only in docs or the workspace version, which no gate reads"
    fi
    if [ -n "$memo" ] && [ "${old##*|}" = "$(resolve_wow)$corpus" ]; then
        echo "ALL GATES GREEN (memoized — $memo; GATES_FORCE=1 re-runs)"
        [ -d target ] && printf '%s\t%s\t%s\t%s\t%s\n' "$(date -u +%FT%TZ)" \
            "$(git rev-parse --short HEAD 2>/dev/null || echo '-')" chain 0 memo >>target/.gates-timing 2>/dev/null
        echo "  (a clean run is the fourth gate: scripts/smoke.sh — live logout/re-login round trip)"
        exit 0
    fi
fi

log="$(mktemp "${TMPDIR:-/tmp}/benilla-gates.XXXXXX")"
skips="$(mktemp "${TMPDIR:-/tmp}/benilla-gates-skips.XXXXXX")"
trap 'rm -f "$log" "$skips"' EXIT

# libtest hides a passing test's output, so `install.rs`'s `skipped` also appends each data-gated
# skip to `$BENILLA_SKIP_LOG`; this prints them, grouped, after a test rung and empties the file.
report_skips() { # $1 = rung name
    [ -s "$skips" ] || return 0
    echo "  $1: $(wc -l <"$skips" | tr -d ' ') data-gated tests SKIPPED on this machine —"
    sort "$skips" | uniq -c | sort -rn | sed 's/^ *\([0-9]*\) \(.*\)/    \1 × \2/'
    echo "    (they run where the data is: docs/CONTRIBUTING.md, \"Setting up\")"
    : >"$skips"
}

# ── Timing ───────────────────────────────────────────────────────────────────────────────────────
# target/.gates-timing gets one tab-separated line per gate: UTC time, HEAD's short sha, gate,
# seconds, verdict. A memo hit and a skipped gate are logged at 0 s, the whole chain as `chain`.
timing="target/.gates-timing"
chain_t0=$SECONDS
tree_sha="$(git rev-parse --short HEAD 2>/dev/null || echo '-')"
note_timing() { # $1 = gate, $2 = seconds, $3 = verdict
    [ -d target ] || return 0
    printf '%s\t%s\t%s\t%s\t%s\n' "$(date -u +%FT%TZ)" "$tree_sha" "$1" "$2" "$3" >>"$timing" 2>/dev/null || true
}

run() {
    local name="$1"
    shift
    local t0=$SECONDS
    if ! "$@" >"$log" 2>&1; then
        echo "GATE FAILED: $name ($((SECONDS - t0)) s)"
        note_timing "$name" "$((SECONDS - t0))" "FAILED"
        # The failing test or error first: a test gate's tail is the doc-test noise after it.
        grep -E 'panicked at|^---- .* ----$|^test .* FAILED$|^ +(FAIL|SIGSEGV|SIGABRT|SIGKILL|TIMEOUT) \[|^error(\[E[0-9]+\])?:' "$log" | head -40
        tail -30 "$log"
        exit 1
    fi
    echo "gate ok: $name ($((SECONDS - t0)) s)"
    note_timing "$name" "$((SECONDS - t0))" "ok"
}

run fmt cargo fmt --all -- --check
# deviation-why: every `Deviation:` comment and `Deviates` row names its reason (`scripts/genmap.sh --check`).
run deviation-why scripts/genmap.sh --check
run clippy cargo clippy --workspace --all-targets -- -D warnings

# test: where the install resolves and the `wow-addons-vanilla` corpus link exists,
# BENILLA_REQUIRE_DATA=1 refuses a data-gated test that skips; with the install alone it would
# fail every corpus test. `$wow_data` is resolved once, for player-tests and the stamp too.
wow_data="$(resolve_wow)"
require_data=""
if [ -n "$wow_data" ] && [ -n "$corpus" ]; then
    require_data=1
else
    echo "gates: NOTE — install or addon corpus not found here (install='${wow_data:-none}'," \
         "corpus=$([ -d "$root/wow-addons-vanilla" ] && echo yes || echo no)):" \
         "data-gated tests skip silently on this machine"
fi
# reference: `reference/` is byte for byte benilla-re's tables at `reference/PIN`. It needs a
# benilla-re checkout ($BENILLA_RE, else `../benilla-re` beside the repo, else beside the main
# checkout when this is a linked worktree) and skips with a line where there is none, unless data
# is required (BENILLA_REQUIRE_DATA, set above where the install and corpus are, or by the caller).
re_checkout=""
primary="$(cd "$(git rev-parse --git-common-dir 2>/dev/null)/.." 2>/dev/null && pwd || true)"
if [ -n "${BENILLA_RE:-}" ] && [ ! -d "$BENILLA_RE/tables" ]; then
    echo "GATE FAILED: reference (BENILLA_RE=$BENILLA_RE holds no benilla-re checkout)"
    exit 1
fi
for c in "${BENILLA_RE:-}" "$root/../benilla-re" "${primary:+$primary/../benilla-re}"; do
    if [ -n "$c" ] && [ -d "$c/tables" ]; then re_checkout="$c"; break; fi
done
if [ -n "$re_checkout" ]; then
    run reference scripts/sync-reference.py "$re_checkout" --check
elif [ -n "$require_data" ] || [ "${BENILLA_REQUIRE_DATA:-}" = "1" ]; then
    echo "GATE FAILED: reference (no benilla-re checkout: set BENILLA_RE, or clone it beside the repo)"
    exit 1
else
    echo "gate SKIPPED: reference (no benilla-re checkout found: BENILLA_RE, ../benilla-re)"
    note_timing reference 0 SKIPPED
fi

run test env ${require_data:+BENILLA_REQUIRE_DATA=1} BENILLA_SKIP_LOG="$skips" "$root/scripts/unit-tests.sh" --workspace
run doctest "$root/scripts/doc-tests.sh" --workspace
report_skips test

# test-no-install: refuses a test that reads the install without `wow_data_or_skip!`. `WOW_DATA=`
# (set, empty) is the resolver's "no install"; no build reads it, so the test binaries are reused.
run test-no-install env -u BENILLA_REQUIRE_DATA WOW_DATA= "$root/scripts/unit-tests.sh" --workspace

# doc-links: refuses a doc link to a `crate::`, `super::`, `self::` or `Self::` path whose leaf is
# declared nowhere in the workspace. Narrow on purpose: every other unresolved link is a convention.
run doc-links scripts/doc-links.py

# message-catalog: `crates/benilla-ui/src/messages/catalog.rs` is what the vendored messages table
# generates, byte for byte.
run message-catalog scripts/gen-message-catalog.py --check

# pass-span-lint: refuses a second `pass_span` on a render pass whose span is still open, a fatal
# wgpu validation error on Vulkan and a silent no-op on Metal and DX12, which no macOS run sees.
run pass-span-lint scripts/pass-span-lint.py

# player-clippy: the player build's own lints, which no other gate sees. `clippy` runs the dev
# feature set and player-tests compiles under `cfg(test)`, where test code uses imports and items
# the shipped library does not; this lints the shipped library and the launcher, with no
# `--all-targets`, so a warning confined to the player graph fails here.
run player-clippy cargo clippy -p benilla -p benilla-app --no-default-features -- -D warnings

# player-tests: the player build, `benilla-app` without `dev`, which compiles out the debug panel,
# perf HUD, inspector, capture harness and probes, so it fails when any other code names one of
# them. Its test build compiles every line of the player graph but the `benilla` launcher, a shim
# with no `dev` seam, so a `cargo build -p benilla --no-default-features` would add only the shim
# and a link. It runs the unit tests of the `cfg(not(feature = "dev"))` code (the resolver skips
# the source tree; the state folder sits beside the binary), which no other gate runs. WOW_DATA, which
# a player build reads too, goes in for the shipped-UI tests that read FrameXML off the install.
# Without `dev` only $BENILLA_ADDON_CORPUS finds the addon corpus, so the link goes in by that name,
# and BENILLA_REQUIRE_DATA refuses a skip here exactly where it does in `test`.
run player-tests env ${wow_data:+WOW_DATA="$wow_data"} \
    ${corpus:+BENILLA_ADDON_CORPUS="$root/wow-addons-vanilla"} \
    ${require_data:+BENILLA_REQUIRE_DATA=1} BENILLA_SKIP_LOG="$skips" \
    "$root/scripts/unit-tests.sh" -p benilla-formats -p benilla-app --no-default-features --lib
report_skips player-tests

# enforcer: `benilla-worldview` boots the engine plugins with no server, login, UI or player, in a
# small window, and refuses any system whose parameters need a gameplay resource, a coupling no
# compiler sees. The client's own resolver decides whether there is an install, so it skips
# exactly where the client could not run.
if cargo run -q -p benilla-formats --example where >/dev/null 2>&1; then
    run enforcer env WOW_WORLDVIEW_CHECK=10 cargo run -q -p benilla-worldview
else
    echo "gate SKIPPED: enforcer (no WoW install found — the engine boot check needs one;"
    echo "             \`cargo run -p benilla-formats --example where\` says where it looked)"
    note_timing enforcer 0 SKIPPED
fi

# enforcer-no-install: the engine boot with no client data, which a dev build reaches only under
# `WOW_DATA=`; refuses a system that needs a resource inserted only when there is client data.
# Five seconds suffice: with nothing to stream, every system validates in the first frames.
run enforcer-no-install env WOW_DATA= WOW_WORLDVIEW_CHECK=5 cargo run -q -p benilla-worldview

# frame: the dev client renders a real frame, the UI-only glue lane (glue-login) and the world
# under the UI (water-night), each a capture into target/frame-gate/; a capture exits nonzero on
# an all-black settled image or a missing file. Needs the install, so it skips where the enforcer
# does, unless data is required.
frame_captures() {
    local scene
    for scene in glue-login water-night; do
        echo "frame: $scene"
        env WOW_CAPTURE="$scene" WOW_CAPTURE_OUT="$root/target/frame-gate/$scene.png" \
            WOW_UNATTENDED=1 WOW_NOSOUND=1 cargo run -q -p benilla || return 1
    done
}
if cargo run -q -p benilla-formats --example where >/dev/null 2>&1; then
    run frame frame_captures
elif [ -n "$require_data" ] || [ "${BENILLA_REQUIRE_DATA:-}" = "1" ]; then
    echo "GATE FAILED: frame (no WoW install found, and data is required)"
    exit 1
else
    echo "gate SKIPPED: frame (no WoW install found — a capture needs one)"
    note_timing frame 0 SKIPPED
fi

echo "ALL GATES GREEN ($((SECONDS - chain_t0)) s; per-gate seconds in $timing)"
note_timing chain "$((SECONDS - chain_t0))" ok

# Stamp only if the tree still hashes as it did at the start: an edit during the run would
# otherwise memoize a green for a tree the chain never saw.
key_end="$(tree_key || true)"
if [ -n "$key_end" ] && [ "$key_end" = "$key_start" ] && [ -d target ]; then
    printf '%s|%s%s\n' "$key_end" "$wow_data" "$corpus" > "$stamp" 2>/dev/null || true
fi

# The clean-run gate, scripts/smoke.sh, needs a server and a window: named here, not run.
echo "  (a clean run is the fourth gate: scripts/smoke.sh — live logout/re-login round trip)"
