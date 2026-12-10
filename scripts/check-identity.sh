#!/bin/sh
# Check that every commit carries the project identity.
#
# The rule is an allow list, not a deny list: this repository belongs to one
# person, and every author and committer must be that person. A deny list only
# catches a name that somebody remembered to add.
#
# Set AERIE_IDENTITY_EMAIL to change the expected address.
set -eu

expected_email="${AERIE_IDENTITY_EMAIL:-rmarrs@gmail.com}"
expected_name="${AERIE_IDENTITY_NAME:-Ryan Marrs}"
# Contributors the owner has named. The list is explicit because the rule is an
# allow list: an address that is not here fails, and adding one is a decision
# somebody makes rather than something that arrives with a pull request.
contributors="${AERIE_CONTRIBUTOR_EMAILS:-jesse@glacken.us}"
# A hosting service writes the merge commit itself, under its own identity. That
# identity is accepted for a merge commit only: a merge introduces no content of
# its own beyond conflict resolution, and its author is the service, not a person.
host_merge_email="${AERIE_HOST_MERGE_EMAIL:-noreply@github.com}"

cd "$(dirname "$0")/.."

if ! command -v git >/dev/null 2>&1; then
  echo "check-identity: git is not installed"
  exit 1
fi

config_email="$(git config --local --get user.email || true)"
config_name="$(git config --local --get user.name || true)"
if [ "$config_email" != "$expected_email" ] || [ "$config_name" != "$expected_name" ]; then
  echo "check-identity: the repository identity is not the project identity"
  echo "  expected: $expected_name <$expected_email>"
  echo "  found:    ${config_name:-<unset>} <${config_email:-<unset>}>"
  echo "  fix: git config user.name '$expected_name'; git config user.email '$expected_email'"
  exit 1
fi

if [ "$(git rev-parse --is-shallow-repository 2>/dev/null || echo false)" = "true" ]; then
  echo "check-identity: shallow clone, only the available history is checked"
fi

# Only the history of the branch being checked, not every ref in the clone. A
# contributor's pull-request branch is fetched into `refs/remotes` and is not this
# project's history until it lands; scanning it made the check fail on a clone that
# had simply looked at a pull request (plan §7.49.103).
allowed="$(printf '%s\n%s\n' "$expected_email" "$(printf '%s' "$contributors" | tr ',' '\n')")"
allowed_merges="$(printf '%s\n%s\n' "$allowed" "$host_merge_email")"

# A hosting service also writes the *committer* of a squash or rebase merge, even when the
# author is the project identity. The author is what names the person, so the committer may be
# the host on any commit while the author must still be on the personal list.
bad_authors="$(
  git log HEAD --no-merges --format='%ae' \
    | grep -v -x -F "$allowed" \
    | sort -u || true
)"
bad_committers="$(
  git log HEAD --no-merges --format='%ce' \
    | grep -v -x -F "$allowed_merges" \
    | sort -u || true
)"
if [ -n "$bad_authors" ] || [ -n "$bad_committers" ]; then
  echo "check-identity: a commit carries an email that is not the project identity"
  printf '%s\n%s\n' "$bad_authors" "$bad_committers" | grep -v '^$' | sed 's/^/  /'
  exit 1
fi

# `--merges` selects commits with two or more parents, so this set is merges only.
bad_merges="$(
  git log HEAD --merges --format='%ae%n%ce' \
    | grep -v -x -F "$allowed_merges" \
    | sort -u || true
)"
if [ -n "$bad_merges" ]; then
  echo "check-identity: a merge commit carries an unknown identity"
  echo "$bad_merges" | sed 's/^/  /'
  exit 1
fi

echo "check-identity: every commit is $expected_name <$expected_email> or a named contributor"
