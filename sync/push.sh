#!/usr/bin/env bash
# One-way copy of git projects from this computer to the home of a substrate:
#   sync/push.sh <ssh-host> <file with paths below ~/dev, one on each line>
# It takes .git, the files that git knows or would add, and .env files. It leaves out what git
# ignores (build results, disk images) and other files over 200 MB, and it never writes on this
# computer. Each finished project gets a line in ~/dev/.koppi-copied on the other side: a
# project without a line is not whole there. A project with a line is left alone, because agents
# may have worked on it there since; KOPPI_AGAIN=1 copies it again, and OVERWRITES that work.
set -uo pipefail
host=$1 list=$2
limit=${KOPPI_BWLIMIT:-650}
exec 9> "${XDG_RUNTIME_DIR:-/tmp}/koppi-push.lock"; flock -n 9 || { echo "a copy runs already"; exit 1; }
files=$(mktemp); trap 'rm -f "$files"' EXIT
copy() { # <subdirectory or .> <more options>
  local sub=$1; shift
  rsync -az --partial --timeout=120 --bwlimit="$limit" -e 'ssh -o BatchMode=yes' \
    --copy-dest="$HOME/.cache/koppi-seed/$project/$sub" "$@" "./$sub/" "$host:dev/$project/$sub/" \
    2> >(grep -v 'copy-dest arg does not exist' >&2)
}
copied=$(ssh -n -o BatchMode=yes "$host" 'cut -f2 dev/.koppi-copied 2>/dev/null') || exit 1
while read -r project; do
  [[ ${KOPPI_AGAIN:-} ]] || ! grep -qxF -- "$project" <<< "$copied" || continue
  cd ~/dev/"$project" 2>/dev/null || continue
  { git ls-files -z --cached --others --exclude-standard
    find . -name '.env*' -type f -size -1M -not -path '*/node_modules/*' -not -path './.git/*' -printf '%P\0'
    [[ -f .git ]] && printf '.git\0'
  } | sort -zu | while IFS= read -r -d '' f; do
    # Not a file that is gone, a repository inside this one, or a large file.
    [[ -L $f || -f $f ]] && [[ -L $f || $(stat -c %s -- "$f") -lt 209715200 ]] && printf '%s\0' "$f"
  done > "$files"
  # In a worktree .git is a file, and it goes with the other files.
  dir="dev/$(printf %q "$project")"; [[ ! -d .git ]] || dir+=/.git
  ssh -n -o BatchMode=yes "$host" "mkdir -p $dir" || { echo "FAIL $(date -Is) $project (mkdir)"; sleep 20; continue; }
  if { [[ ! -d .git ]] || copy .git --delete; } && copy . --from0 --files-from="$files"; then
    line="$(date -Is)	$project	$(git rev-parse --short HEAD 2>/dev/null)"
    ssh -n -o BatchMode=yes "$host" "printf '%s\n' $(printf %q "$line") >> dev/.koppi-copied"
    echo "ok   $line"
  else
    echo "FAIL $(date -Is) $project"
  fi
done < "$list"
echo "end $(date -Is)"
