#!/usr/bin/env bash
# Compare against the whole push or PR. Manual and first pushes have no baseline.
set -euo pipefail
export RUSTFLAGS=""
flags=(--workspace --all-targets --locked)
lint_current() {
    cargo clippy "${flags[@]}" -- -A unknown-lints
}
if [[ "$GITHUB_EVENT_NAME" == workflow_dispatch ||
      ( "$GITHUB_EVENT_NAME" == push && "${BASE_SHA:-}" == 0000000000000000000000000000000000000000 ) ]]; then
    lint_current
    exit 0
fi

baseline_unavailable() {
    if [[ "$GITHUB_EVENT_NAME" != push ]]; then
        echo "Cannot check the pull request baseline" >&2
        exit 1
    fi
    echo "::warning::Previous revision unavailable or failed to build. Checking current revision only."
    lint_current
    exit 0
}

[[ "${BASE_SHA:-}" =~ ^[0-9a-f]{40}$ ]] || baseline_unavailable
if ! git cat-file -e "$BASE_SHA^{commit}" 2>/dev/null; then
    git fetch --no-tags --depth=1 origin "$BASE_SHA" || baseline_unavailable
fi

work=$(mktemp -d "$RUNNER_TEMP/clippy.XXXXXXXX")
base_dir="$work/base"
git worktree add --detach "$base_dir" "$BASE_SHA"
trap 'git worktree remove --force "$base_dir"; rmdir "$work"' EXIT
base_log="$RUNNER_TEMP/clippy-base.jsonl"
current_log="$RUNNER_TEMP/clippy-current.jsonl"
compare=()
if [[ "$GITHUB_EVENT_NAME" == push ]]; then
    compare+=(--advisory)
fi

# Reuse the already built media prefix only with identical build inputs.
baseline() (
    cd "$base_dir" || exit 1
    # Cargo can reuse stale workspace crates across worktrees with the same relative paths.
    export CARGO_TARGET_DIR="$base_dir/target/cargo"
    if git diff --quiet "$BASE_SHA" "$GITHUB_SHA" -- tools/build-ffmpeg.sh tools/build-openh264.sh \
        third-party/ffmpeg third-party/openh264 crates/pocket-winceapi/build.rs &&
        grep -q POCKETHLE_FFMPEG_STATIC_DIR crates/pocket-winceapi/build.rs; then
        export POCKETHLE_FFMPEG_STATIC_DIR="$GITHUB_WORKSPACE/target/native/ffmpeg/x86_64-unknown-linux-gnu"
    else
        bash tools/build-ffmpeg.sh x86_64-unknown-linux-gnu 4 || exit 1
    fi
    cargo clippy "${flags[@]}" --message-format=json -- -A unknown-lints > "$base_log"
)
baseline || baseline_unavailable
cargo clippy "${flags[@]}" --message-format=json -- -A unknown-lints > "$current_log"
python3 tools/check-clippy-regressions.py "${compare[@]}" \
    "$base_dir" "$base_log" "$GITHUB_WORKSPACE" "$current_log"
