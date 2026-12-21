#!/usr/bin/env bash
# Takes what changed in the original Spotifast into this fork, as one commit
# of the fork's own:
#
#     packaging/fork-merge.sh ORIGINAL CHANGES
#
# ORIGINAL is the original's newest commit, such as upstream/main. Its new
# commits are written to CHANGES, one line each. Without any, CHANGES is
# empty and nothing is committed.
#
# Where both changed the same lines, the fork's side stays. A merge Git can't
# finish ends with an error and changes nothing.
#
# This is no merge commit, because that would bring the original's commits
# into the fork, and GitHub lets no workflow push a commit that changes a
# workflow file, as some of those do. The fork has its own workflows, so the
# original's are left out. packaging/original-commit remembers how far the
# fork follows the original, which a merge commit would have done.
set -euo pipefail

original=$(git rev-parse --verify "$1^{commit}")
changes=$2
followed=packaging/original-commit

base=$(git merge-base HEAD "$original")
if [ -f "$followed" ]; then
  noted=$(tr -d '[:space:]' < "$followed")
  # A merge done by hand may be further on than the last one noted.
  if git merge-base --is-ancestor "$base" "$noted"; then
    base=$noted
  fi
fi

if git merge-base --is-ancestor "$original" "$base"; then
  echo "The original has nothing new."
  : > "$changes"
  exit 0
fi
git log --no-merges --format='- %s' "$base..$original" > "$changes"

if ! merged=$(git merge-tree --write-tree --messages -X ours --merge-base="$base" HEAD "$original"); then
  echo "$merged"
  echo "::error::Git can't finish this merge. It needs a person."
  exit 1
fi
tree=${merged%%$'\n'*}

git read-tree -m -u HEAD "$tree"
git rm -rq --cached --ignore-unmatch .github/workflows
rm -rf .github/workflows
git checkout HEAD -- .github/workflows
echo "$original" > "$followed"
git add "$followed"

{
  echo "Take in the original Spotifast up to $(git rev-parse --short "$original")"
  echo
  echo "From https://github.com/crmne/spotifast, without its workflows:"
  echo
  git log --no-merges --reverse --format='- %h %s (%an)' "$base..$original"
} | git commit -q -F -
git show --stat --oneline --no-renames HEAD | tail -n 40
