#!/usr/bin/env bash
# The Linux payload of a release, which `wtd peer update` installs in WSL: worktree-dev-<ver>-linux-x64.tar.gz,
# laid out like the Windows one (assemble-payload.ps1).
#   pack-linux.sh <version> <folder with the built wtd> <out dir>
set -euo pipefail
ver=$1 bin=$2 out=$3
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "$out"
p="$(mktemp -d)"; trap 'rm -rf "$p"' EXIT
mkdir -p "$p/bin" "$p/expert" "$p/reviews"
install -m 755 "$bin/wtd" "$p/bin/wtd"
for d in templates hooks scripts completions expert/.claude reviews/.claude; do cp -r "$root/.wtd/$d" "$p/$d"; done
find "$p/templates" \( -name '*.vsix' -o -name __pycache__ \) -prune -exec rm -rf {} +
python3 "$root/.wtd/templates/vscode-claude-status/build-vsix.py" --version "${ver%%-*}" --instance next --out "$p/claude-status-next.vsix"
echo "$ver" > "$p/version.txt"
tar -czf "$out/worktree-dev-$ver-linux-x64.tar.gz" --owner=0 --group=0 -C "$p" .
echo "wrote $out/worktree-dev-$ver-linux-x64.tar.gz"
