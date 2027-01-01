#!/usr/bin/env bash
# Runs the new tests as they are, then each take-back alone, and says what every test did.
cd "$(dirname "$0")/.." || exit 2
logs=proof-logs
mkdir -p "$logs"
summary=$logs/summary.txt
: > "$summary"

run() { # take-back, expected (passed|failed), package, target, tests...
  local name=$1 expect=$2 pkg=$3 target=$4 log t got
  shift 4
  log="$logs/$name-$expect-$pkg-${target##* }.log"
  echo "::group::$name $pkg $target (expected: $expect)"
  # shellcheck disable=SC2086
  timeout 1800 cargo test -p "$pkg" $target --no-fail-fast -- "$@" > "$log" 2>&1
  if grep -q "could not compile" "$log"; then
    grep -E -A12 "^error" "$log" | head -80
  fi
  sed -n '/^failures:/,/^test result/p' "$log" | head -200
  grep -E "^test result" "$log"
  echo "::endgroup::"
  for t in "$@"; do
    if grep -qE "^test ([A-Za-z0-9_]+::)*$t( - should panic)? \.\.\. .*FAILED|^---- ([A-Za-z0-9_]+::)*$t stdout" "$log"; then got=failed
    elif grep -qE "^test ([A-Za-z0-9_]+::)*$t( - should panic)? \.\.\. ok" "$log"; then got=passed
    elif grep -q "could not compile" "$log"; then got=compile-error
    else got=not-run; fi
    echo "$name|$pkg $target|$t|$expect|$got" >> "$summary"
  done
}

echo "### baseline: nothing taken back"
run baseline passed telefs-ipc "--lib" recovery_messages_cross_the_wire_and_keep_their_secrets
run baseline passed telefs-telegram "--lib" the_recovery_envelope_stays_in_the_head_until_it_is_taken_away
run baseline passed telefs-agent "--test recovery" a_dropped_field_comes_back_and_a_removed_one_stays_removed changing_the_password_keeps_recovery_and_giving_the_drive_up_forgets_it
run baseline passed telefs-android-bridge "--test recovery" a_new_password_that_did_not_reach_the_channel_goes_with_the_next_sync
run baseline passed telefs-core "--test versions" a_version_is_deleted_for_good_and_one_moved_out_is_an_ordinary_file turning_it_off_keeps_what_exists_until_it_expires off_by_default_an_edit_keeps_nothing ignored_types_and_other_folders_are_left_alone
run baseline passed telefs-ui "--lib" neither_the_tray_nor_a_sign_out_takes_an_unwritten_key_away versions_that_cannot_be_read_do_not_stay_loading

# Debug prints a secret
echo "### x01-debug-shows-secrets: Debug prints a secret"
git apply .proof/x01-debug-shows-secrets.patch || echo "x01-debug-shows-secrets||PATCH|applied|failed" >> "$summary"
run x01-debug-shows-secrets failed telefs-ipc "--lib" recovery_messages_cross_the_wire_and_keep_their_secrets
git checkout -q -- crates

# taking the envelope away leaves the one the head had
echo "### x02-removal-inherited: taking the envelope away leaves the one the head had"
git apply .proof/x02-removal-inherited.patch || echo "x02-removal-inherited||PATCH|applied|failed" >> "$summary"
run x02-removal-inherited failed telefs-telegram "--lib" the_recovery_envelope_stays_in_the_head_until_it_is_taken_away
git checkout -q -- crates

# the PC's copy is published over another device's head too
echo "### x03-copy-over-anothers-head: the PC's copy is published over another device's head too"
git apply .proof/x03-copy-over-anothers-head.patch || echo "x03-copy-over-anothers-head||PATCH|applied|failed" >> "$summary"
run x03-copy-over-anothers-head failed telefs-agent "--test recovery" a_dropped_field_comes_back_and_a_removed_one_stays_removed
git checkout -q -- crates

# changing the password on the PC takes recovery out
echo "### x04-pc-change-password-drops: changing the password on the PC takes recovery out"
git apply .proof/x04-pc-change-password-drops.patch || echo "x04-pc-change-password-drops||PATCH|applied|failed" >> "$summary"
run x04-pc-change-password-drops failed telefs-agent "--test recovery" changing_the_password_keeps_recovery_and_giving_the_drive_up_forgets_it
git checkout -q -- crates

# a sync does not see that the password's key changed
echo "### x05-sync-misses-new-password: a sync does not see that the password's key changed"
git apply .proof/x05-sync-misses-new-password.patch || echo "x05-sync-misses-new-password||PATCH|applied|failed" >> "$summary"
run x05-sync-misses-new-password failed telefs-android-bridge "--test recovery" a_new_password_that_did_not_reach_the_channel_goes_with_the_next_sync
git checkout -q -- crates

# a file moved out of the versions folder is still a version
echo "### x06-moved-out-still-a-version: a file moved out of the versions folder is still a version"
git apply .proof/x06-moved-out-still-a-version.patch || echo "x06-moved-out-still-a-version||PATCH|applied|failed" >> "$summary"
run x06-moved-out-still-a-version failed telefs-core "--test versions" a_version_is_deleted_for_good_and_one_moved_out_is_an_ordinary_file
git checkout -q -- crates

# turning the option off deletes the versions
echo "### x07-turning-off-deletes: turning the option off deletes the versions"
git apply .proof/x07-turning-off-deletes.patch || echo "x07-turning-off-deletes||PATCH|applied|failed" >> "$summary"
run x07-turning-off-deletes failed telefs-core "--test versions" turning_it_off_keeps_what_exists_until_it_expires
git checkout -q -- crates

# a drive where nothing was ever chosen keeps versions
echo "### x08-never-saved-means-on: a drive where nothing was ever chosen keeps versions"
git apply .proof/x08-never-saved-means-on.patch || echo "x08-never-saved-means-on||PATCH|applied|failed" >> "$summary"
run x08-never-saved-means-on failed telefs-core "--test versions" off_by_default_an_edit_keeps_nothing
git checkout -q -- crates

# the chosen folders are not looked at
echo "### x09-chosen-folders-ignored: the chosen folders are not looked at"
git apply .proof/x09-chosen-folders-ignored.patch || echo "x09-chosen-folders-ignored||PATCH|applied|failed" >> "$summary"
run x09-chosen-folders-ignored failed telefs-core "--test versions" ignored_types_and_other_folders_are_left_alone
git checkout -q -- crates

# signing out closes an unwritten recovery key
echo "### x10-sign-out-takes-key: signing out closes an unwritten recovery key"
git apply .proof/x10-sign-out-takes-key.patch || echo "x10-sign-out-takes-key||PATCH|applied|failed" >> "$summary"
run x10-sign-out-takes-key failed telefs-ui "--lib" neither_the_tray_nor_a_sign_out_takes_an_unwritten_key_away
git checkout -q -- crates

# neither disconnect rule closes a versions window that is still loading
echo "### x11-disconnect-both-rules: neither disconnect rule closes a versions window that is still loading"
git apply .proof/x11-disconnect-both-rules.patch || echo "x11-disconnect-both-rules||PATCH|applied|failed" >> "$summary"
run x11-disconnect-both-rules failed telefs-ui "--lib" versions_that_cannot_be_read_do_not_stay_loading
git checkout -q -- crates

# only the versions window's own rule is taken back
echo "### x12-disconnect-versions-rule-only: only the versions window's own rule is taken back"
git apply .proof/x12-disconnect-versions-rule-only.patch || echo "x12-disconnect-versions-rule-only||PATCH|applied|failed" >> "$summary"
run x12-disconnect-versions-rule-only passed telefs-ui "--lib" versions_that_cannot_be_read_do_not_stay_loading
git checkout -q -- crates

echo "### summary (take-back|package|test|expected|got)"
cat "$summary"
echo "### not as expected"
awk -F'|' '$4 != $5' "$summary" | tee "$logs/unexpected.txt"
test ! -s "$logs/unexpected.txt"
