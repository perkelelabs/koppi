#!/usr/bin/env bash
# One-way copy of the conversations of the agents from this computer to a substrate, so that
# --resume works there: sync/histories.sh <ssh-host> [<days>]
# Never a login: those stay where they are, because their refresh tokens work only once.
set -uo pipefail
host=$1 days=${2:-14}
cd || exit 1
tmp=$(mktemp -d); trap 'rm -r "$tmp"' EXIT
send() { # <name for the log>, and paths on stdin
  if rsync -aRz --from0 --files-from=- --update --partial --timeout=120 --bwlimit="${KOPPI_BWLIMIT:-650}" \
      -e 'ssh -o BatchMode=yes' ./ "$host:"; then
    echo "ok   $(date -Is) $1"
  else
    echo "FAIL $(date -Is) $1 (rsync $?)"
  fi
}
logins=(-not -iname '*oauth*' -not -iname '*token*' -not -iname '*credentials*' -not -name 'auth*.json*')
printf '%s\0' .codex/hooks.json .codex/history.jsonl .codex/session_index.jsonl .gemini/settings.json \
  .claude/history.jsonl .gemini/antigravity-cli/history.jsonl .gemini/antigravity-cli/settings.json \
  | while IFS= read -r -d '' f; do [[ -f $f ]] && printf '%s\0' "$f"; done | send settings
find .gemini/config .gemini/antigravity-cli/annotations .claude/plans .local/state/agents -type f "${logins[@]}" -print0 | send small
find .claude/projects -type f \( -path '*/memory/*' -o -mtime -"$days" \) "${logins[@]}" -print0 | send claude
find .codex/sessions -type f -mtime -"$days" "${logins[@]}" -print0 | send codex
# A database that is in use now is not whole in a copy: it goes the next time.
find .gemini/antigravity-cli/conversations -name '*.db' -mtime -"$days" -mmin +10 -print0 \
  | while IFS= read -r -d '' f; do [[ -e $f-wal ]] || printf '%s\0' "$f"; done | send agy
find .gemini/antigravity-cli/brain -type f -mtime -"$days" -size -5M "${logins[@]}" -print0 | send agy-files
# The lists of conversations, as whole copies; only when the other side has none yet.
for db in .codex/state_5.sqlite .gemini/antigravity-cli/conversation_summaries.db; do
  mkdir -p "$tmp/$(dirname "$db")"
  python3 -c 'import sqlite3,sys; a=sqlite3.connect(f"file:{sys.argv[1]}?mode=ro",uri=True); b=sqlite3.connect(sys.argv[2]); a.backup(b); b.close()' \
    "$db" "$tmp/$db" && rsync -az --ignore-existing --timeout=120 -e 'ssh -o BatchMode=yes' "$tmp/$db" "$host:$db" \
    && echo "ok   $(date -Is) $db"
done
echo "end $(date -Is)"
