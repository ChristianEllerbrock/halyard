#!/bin/sh
# Prints the notes of the release about to be made: the newest section of CHANGELOG.md, or the
# commits since the last build when that section belongs to a build that is out already.
set -eu
cd "$(dirname "$0")/.."

top=$(sed -n 's/^## //p' CHANGELOG.md | head -1)
number=$(printf '%s\n' "$top" | sed -n 's/^Build \([0-9][0-9]*\).*/\1/p')
notes=$(awk '/^## /{n++; next} n==1' CHANGELOG.md | sed '/./,$!d')

if [ -n "$notes" ] && { [ -z "$number" ] || [ -z "$(git tag --list "build-$number")" ]; }; then
    printf '%s\n' "$notes"
else
    last=$(git tag --list 'build-*' --sort=-v:refname | head -1)
    git log --no-merges --format='- %s' ${last:+"$last.."}HEAD
fi
