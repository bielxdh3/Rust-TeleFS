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
run baseline passed telefs-core "--lib" a_part_an_unfinished_copy_shares_is_kept_for_the_backup publishing_with_50_000_versions_does_not_read_them_all a_crash_after_a_restore_commits_shows_the_restored_content a_crash_before_the_publish_commits_loses_neither_content a_crash_after_the_publish_commits_loses_neither_content a_pass_with_nothing_due_reads_no_version a_pass_after_a_change_reads_only_the_files_that_changed a_lowered_limit_applies_to_every_file_at_the_next_pass a_file_that_takes_a_name_with_history_is_limited_with_it a_removed_file_leaves_its_history_to_be_limited_by_name a_page_of_the_list_reads_the_page_and_not_the_list the_next_page_starts_after_the_last_entry_shown the_pages_together_are_the_whole_list a_page_of_the_list_is_searched_in_order a_damaged_recovery_envelope_is_refused a_mistyped_recovery_key_is_refused a_recovery_key_is_written_in_groups_and_read_back_as_people_copy_it a_new_password_is_set_over_the_same_master_key_without_the_old_one the_recovery_key_alone_opens_its_envelope_and_no_other_key_does what_the_phone_keeps_is_read_back_and_a_half_is_not_the_master_key with_both_required_neither_the_key_nor_the_phone_opens_the_envelope
run baseline passed telefs-core "--test versions" an_edit_keeps_the_replaced_content_without_uploading_again a_message_is_deleted_only_when_no_file_or_version_uses_it a_retained_backup_keeps_the_messages_of_a_removed_version a_rename_counts_only_when_asked versions_follow_a_renamed_file a_save_by_replace_keeps_the_replaced_file a_version_is_deleted_for_good_and_one_moved_out_is_an_ordinary_file content_never_confirmed_is_never_a_version identical_content_makes_no_version the_minimum_time_keeps_the_older_content_and_skips_the_ones_between off_by_default_an_edit_keeps_nothing ignored_types_and_other_folders_are_left_alone emptying_the_bin_removes_the_versions_of_the_files_in_it emptying_the_bin_leaves_the_versions_that_a_file_of_that_name_still_uses restoring_puts_the_content_back_and_keeps_todays_as_a_version restoring_is_refused_while_the_file_has_unconfirmed_changes with_the_bin_off_versions_wait_and_bring_a_deleted_file_back the_limit_per_file_removes_the_oldest_first the_limit_of_space_removes_the_oldest_first turning_it_off_keeps_what_exists_until_it_expires encrypted_versions_are_readable_and_restorable a_version_of_a_bundled_file_survives_the_rewriting_of_its_bundle versions_reach_the_other_pc_before_the_content_that_replaced_them
run baseline passed telefs-core "--test trash" the_versions_folder_can_be_kept_out_of_the_drive
run baseline passed telefs-android-bridge "--test recovery" with_both_required_neither_alone_is_enough a_damaged_envelope_is_refused_and_not_reported_as_on a_drive_without_a_password_has_nothing_to_recover removing_the_recovery_key_takes_it_out_of_the_channel an_older_release_that_drops_the_field_is_seen_and_undone changing_the_password_keeps_recovery a_new_phone_recovers_with_the_key_and_reads_the_files_as_they_are this_phone_alone_sets_a_new_password_and_publishes_nothing_of_it a_new_password_that_did_not_reach_the_channel_goes_with_the_next_sync a_set_up_that_does_not_reach_the_channel_leaves_nothing_on a_recovery_key_sets_a_new_password_without_the_old_one
run baseline passed telefs-agent "--test recovery" with_both_required_neither_alone_is_enough a_head_written_by_the_phones_code_keeps_its_recovery a_dropped_field_comes_back_and_a_removed_one_stays_removed a_set_up_cut_short_is_undone_by_the_next_backup a_new_pc_recovers_with_the_key_and_reads_the_files_as_they_are this_pc_alone_sets_a_new_password_and_publishes_nothing_of_it a_recovery_key_sets_a_new_password_without_the_old_one a_set_up_that_does_not_reach_the_channel_leaves_nothing_on changing_the_password_keeps_recovery_and_giving_the_drive_up_forgets_it recovery_is_set_up_only_on_a_mounted_drive_with_nothing_uploading a_dropped_field_does_not_let_this_pc_throw_its_half_away a_dropped_field_does_not_let_trusting_this_pc_overwrite_its_half a_key_nobody_said_they_wrote_down_is_reported_so a_restore_finished_by_a_restart_does_not_bring_a_removed_key_back turning_encryption_off_and_on_keeps_this_pcs_half a_half_another_device_replaced_is_not_shown_as_this_pcs a_pc_that_cannot_keep_its_secret_still_shows_the_new_key this_pc_says_that_it_holds_half_of_a_recovery a_key_replaced_on_another_device_no_longer_opens_here a_replacement_cut_short_leaves_the_old_key_working
run baseline passed telefs-telegram "--lib" a_head_without_encryption_never_carries_a_recovery_envelope the_recovery_envelope_stays_in_the_head_until_it_is_taken_away
run baseline passed telefs-ipc "--lib" a_secret_is_wiped_when_it_goes recovery_messages_cross_the_wire_and_keep_their_secrets version_requests_cross_the_wire_with_the_owners_defaults
run baseline passed telefs-android-bridge "--test versions" versions_are_listed_restored_and_deleted_and_their_folder_is_not_listed the_settings_cross_the_bridge_unchanged
run baseline passed telefs-agent "--lib" a_long_list_of_versions_is_sent_one_page_at_a_time saving_from_the_window_keeps_a_rule_it_cannot_show a_page_of_versions_with_older_ones_never_reads_as_the_last
run baseline passed telefs-agent "--test lifecycle" earlier_versions_are_set_listed_restored_and_deleted_on_request the_next_page_of_versions_goes_on_where_the_last_one_ended
run baseline passed telefs-ui "--lib" a_recovery_key_is_shown_once_and_stays_until_it_was_written_down requiring_both_warns_before_anything_is_sent a_forgotten_password_is_offered_only_when_recovery_is_set_up a_pc_that_is_trusted_needs_no_recovery_key a_password_that_does_not_open_an_adopted_drive_offers_recovery password_recovery_dialogs_name_their_controls_and_warn_at_the_choice done_says_the_key_was_written_down_and_takes_it_off_the_clipboard neither_the_tray_nor_a_sign_out_takes_an_unwritten_key_away removing_a_drive_asks_whether_this_pc_holds_half_of_its_recovery a_recovery_key_is_written_as_a_secret recovery_warns_before_a_half_is_destroyed_and_about_an_unconfirmed_key a_version_is_restored_or_deleted_only_after_asking an_older_agent_is_told_apart_from_a_failure the_size_difference_is_chosen_for_each_drive version_settings_are_sent_only_when_saved versions_are_read_a_page_at_a_time a_date_is_written_the_way_the_language_writes_it versions_that_cannot_be_read_do_not_stay_loading each_version_shows_its_date_and_can_be_restored_or_deleted the_size_difference_has_a_sign_as_well_as_a_colour turning_versions_on_warns_before_it_is_saved a_list_that_shrank_goes_straight_to_its_last_page a_restore_or_delete_that_failed_reads_the_list_again the_versions_folder_switch_is_saved_on_this_pc the_versions_window_closes_when_its_drive_is_unmounted the_versions_folder_is_shown_until_switched_off a_version_number_field_takes_digits_only another_page_of_versions_starts_at_its_top asking_about_a_version_keeps_the_keyboard_on_its_row

# volume.rs: a message shared with a staged copy is deletable again, and any non-obsolete row drops the obsolete ones
echo "### c01-shared-part: volume.rs: a message shared with a staged copy is deletable again, and any non-obsolete row drops the obsolete ones"
git apply .proof/c01-shared-part.patch || echo "c01-shared-part||PATCH|applied|failed" >> "$summary"
run c01-shared-part failed telefs-core "--lib" a_part_an_unfinished_copy_shares_is_kept_for_the_backup
git checkout -q -- crates

# the newest version of a file is found by reading every version
echo "### c02-publish-reads-all: the newest version of a file is found by reading every version"
git apply .proof/c02-publish-reads-all.patch || echo "c02-publish-reads-all||PATCH|applied|failed" >> "$summary"
run c02-publish-reads-all failed telefs-core "--lib" publishing_with_50_000_versions_does_not_read_them_all
git checkout -q -- crates

# the crash point of a restore is reached before the switch is committed
echo "### c03-restore-not-committed: the crash point of a restore is reached before the switch is committed"
git apply .proof/c03-restore-not-committed.patch || echo "c03-restore-not-committed||PATCH|applied|failed" >> "$summary"
run c03-restore-not-committed failed telefs-core "--lib" a_crash_after_a_restore_commits_shows_the_restored_content
git checkout -q -- crates

# publication retires the old parts before the version copies them
echo "### c04-publish-retires-first: publication retires the old parts before the version copies them"
git apply .proof/c04-publish-retires-first.patch || echo "c04-publish-retires-first||PATCH|applied|failed" >> "$summary"
run c04-publish-retires-first failed telefs-core "--lib" a_crash_before_the_publish_commits_loses_neither_content a_crash_after_the_publish_commits_loses_neither_content
run c04-publish-retires-first failed telefs-core "--test versions" an_edit_keeps_the_replaced_content_without_uploading_again
git checkout -q -- crates

# a version's row does not count as a use of a message
echo "### c05-version-not-a-user: a version's row does not count as a use of a message"
git apply .proof/c05-version-not-a-user.patch || echo "c05-version-not-a-user||PATCH|applied|failed" >> "$summary"
run c05-version-not-a-user failed telefs-core "--test versions" a_message_is_deleted_only_when_no_file_or_version_uses_it
git checkout -q -- crates

# a removed version's rows are released with no time, so a retained backup does not protect them
echo "### c06-removed-version-ignores-backup: a removed version's rows are released with no time, so a retained backup does not protect them"
git apply .proof/c06-removed-version-ignores-backup.patch || echo "c06-removed-version-ignores-backup||PATCH|applied|failed" >> "$summary"
run c06-removed-version-ignores-backup failed telefs-core "--test versions" a_retained_backup_keeps_the_messages_of_a_removed_version
git checkout -q -- crates

# a rename never counts, and versions are found by path only
echo "### c07-renames: a rename never counts, and versions are found by path only"
git apply .proof/c07-renames.patch || echo "c07-renames||PATCH|applied|failed" >> "$summary"
run c07-renames failed telefs-core "--test versions" a_rename_counts_only_when_asked versions_follow_a_renamed_file
git checkout -q -- crates

# a file replaced by a rename over it is not kept
echo "### c08-overwritten-not-kept: a file replaced by a rename over it is not kept"
git apply .proof/c08-overwritten-not-kept.patch || echo "c08-overwritten-not-kept||PATCH|applied|failed" >> "$summary"
run c08-overwritten-not-kept failed telefs-core "--test versions" a_save_by_replace_keeps_the_replaced_file
git checkout -q -- crates

# a version deleted as a file goes to the recycle bin
echo "### c09-versions-go-to-bin: a version deleted as a file goes to the recycle bin"
git apply .proof/c09-versions-go-to-bin.patch || echo "c09-versions-go-to-bin||PATCH|applied|failed" >> "$summary"
run c09-versions-go-to-bin failed telefs-core "--test versions" a_version_is_deleted_for_good_and_one_moved_out_is_an_ordinary_file
git checkout -q -- crates

# a file that was never published gets a version of nothing
echo "### c10-unpublished-kept: a file that was never published gets a version of nothing"
git apply .proof/c10-unpublished-kept.patch || echo "c10-unpublished-kept||PATCH|applied|failed" >> "$summary"
run c10-unpublished-kept failed telefs-core "--test versions" content_never_confirmed_is_never_a_version
git checkout -q -- crates

# identical content makes a version, and the minimum time between versions is ignored
echo "### c11-identical-and-minimum-time: identical content makes a version, and the minimum time between versions is ignored"
git apply .proof/c11-identical-and-minimum-time.patch || echo "c11-identical-and-minimum-time||PATCH|applied|failed" >> "$summary"
run c11-identical-and-minimum-time failed telefs-core "--test versions" identical_content_makes_no_version the_minimum_time_keeps_the_older_content_and_skips_the_ones_between
git checkout -q -- crates

# versions are on by default, and no type is ignored
echo "### c12-off-default-and-ignored-types: versions are on by default, and no type is ignored"
git apply .proof/c12-off-default-and-ignored-types.patch || echo "c12-off-default-and-ignored-types||PATCH|applied|failed" >> "$summary"
run c12-off-default-and-ignored-types failed telefs-core "--test versions" off_by_default_an_edit_keeps_nothing ignored_types_and_other_folders_are_left_alone
git checkout -q -- crates

# emptying the bin leaves the versions of what it removes
echo "### c13-bin-keeps-versions: emptying the bin leaves the versions of what it removes"
git apply .proof/c13-bin-keeps-versions.patch || echo "c13-bin-keeps-versions||PATCH|applied|failed" >> "$summary"
run c13-bin-keeps-versions failed telefs-core "--test versions" emptying_the_bin_removes_the_versions_of_the_files_in_it
git checkout -q -- crates

# emptying the bin takes the versions a file of that name still uses
echo "### c14-bin-takes-shared-versions: emptying the bin takes the versions a file of that name still uses"
git apply .proof/c14-bin-takes-shared-versions.patch || echo "c14-bin-takes-shared-versions||PATCH|applied|failed" >> "$summary"
run c14-bin-takes-shared-versions failed telefs-core "--test versions" emptying_the_bin_leaves_the_versions_that_a_file_of_that_name_still_uses
git checkout -q -- crates

# restore keeps nothing of today's content, takes an unconfirmed file, and cannot remake a deleted one
echo "### c15-restore: restore keeps nothing of today's content, takes an unconfirmed file, and cannot remake a deleted one"
git apply .proof/c15-restore.patch || echo "c15-restore||PATCH|applied|failed" >> "$summary"
run c15-restore failed telefs-core "--test versions" restoring_puts_the_content_back_and_keeps_todays_as_a_version restoring_is_refused_while_the_file_has_unconfirmed_changes with_the_bin_off_versions_wait_and_bring_a_deleted_file_back
git checkout -q -- crates

# both limits remove the newest first
echo "### c16-limits-newest-first: both limits remove the newest first"
git apply .proof/c16-limits-newest-first.patch || echo "c16-limits-newest-first||PATCH|applied|failed" >> "$summary"
run c16-limits-newest-first failed telefs-core "--test versions" the_limit_per_file_removes_the_oldest_first the_limit_of_space_removes_the_oldest_first
git checkout -q -- crates

# with the option off nothing expires any more
echo "### c17-off-stops-expiry: with the option off nothing expires any more"
git apply .proof/c17-off-stops-expiry.patch || echo "c17-off-stops-expiry||PATCH|applied|failed" >> "$summary"
run c17-off-stops-expiry failed telefs-core "--test versions" turning_it_off_keeps_what_exists_until_it_expires
git checkout -q -- crates

# a version's parts do not carry the identity they were sealed under
echo "### c18-seal-lost: a version's parts do not carry the identity they were sealed under"
git apply .proof/c18-seal-lost.patch || echo "c18-seal-lost||PATCH|applied|failed" >> "$summary"
run c18-seal-lost failed telefs-core "--test versions" encrypted_versions_are_readable_and_restorable
git checkout -q -- crates

# rewriting a shared document moves the files and drops the versions
echo "### c19-bundle-drops-versions: rewriting a shared document moves the files and drops the versions"
git apply .proof/c19-bundle-drops-versions.patch || echo "c19-bundle-drops-versions||PATCH|applied|failed" >> "$summary"
run c19-bundle-drops-versions failed telefs-core "--test versions" a_version_of_a_bundled_file_survives_the_rewriting_of_its_bundle
git checkout -q -- crates

# sync sends versions after the content that replaced them
echo "### c20-versions-sent-last: sync sends versions after the content that replaced them"
git apply .proof/c20-versions-sent-last.patch || echo "c20-versions-sent-last||PATCH|applied|failed" >> "$summary"
run c20-versions-sent-last failed telefs-core "--test versions" versions_reach_the_other_pc_before_the_content_that_replaced_them
git checkout -q -- crates

# the periodic pass reads every version each time
echo "### g1-pass-reads-all: the periodic pass reads every version each time"
git apply .proof/g1-pass-reads-all.patch || echo "g1-pass-reads-all||PATCH|applied|failed" >> "$summary"
run g1-pass-reads-all failed telefs-core "--lib" a_pass_with_nothing_due_reads_no_version a_pass_after_a_change_reads_only_the_files_that_changed
run g1-pass-reads-all passed telefs-core "--lib" a_lowered_limit_applies_to_every_file_at_the_next_pass a_file_that_takes_a_name_with_history_is_limited_with_it a_removed_file_leaves_its_history_to_be_limited_by_name
git checkout -q -- crates

# the periodic pass looks at age alone
echo "### g2-pass-age-only: the periodic pass looks at age alone"
git apply .proof/g2-pass-age-only.patch || echo "g2-pass-age-only||PATCH|applied|failed" >> "$summary"
run g2-pass-age-only failed telefs-core "--lib" a_lowered_limit_applies_to_every_file_at_the_next_pass a_file_that_takes_a_name_with_history_is_limited_with_it a_removed_file_leaves_its_history_to_be_limited_by_name
git checkout -q -- crates

# a page is cut out of the whole list, by position
echo "### h1-page-reads-list: a page is cut out of the whole list, by position"
git apply .proof/h1-page-reads-list.patch || echo "h1-page-reads-list||PATCH|applied|failed" >> "$summary"
run h1-page-reads-list failed telefs-core "--lib" a_page_of_the_list_reads_the_page_and_not_the_list the_next_page_starts_after_the_last_entry_shown
git checkout -q -- crates

# the oldest entry of a page is not compared with the version before it
echo "### h2-page-edge-difference: the oldest entry of a page is not compared with the version before it"
git apply .proof/h2-page-edge-difference.patch || echo "h2-page-edge-difference||PATCH|applied|failed" >> "$summary"
run h2-page-edge-difference failed telefs-core "--lib" the_pages_together_are_the_whole_list
git checkout -q -- crates

# the page query cannot take its order from the index
echo "### h3-page-sorted: the page query cannot take its order from the index"
git apply .proof/h3-page-sorted.patch || echo "h3-page-sorted||PATCH|applied|failed" >> "$summary"
run h3-page-sorted failed telefs-core "--lib" a_page_of_the_list_is_searched_in_order
git checkout -q -- crates

# only the recycle bin folder can be kept out of the drive
echo "### t1-versions-folder-never-hidden: only the recycle bin folder can be kept out of the drive"
git apply .proof/t1-versions-folder-never-hidden.patch || echo "t1-versions-folder-never-hidden||PATCH|applied|failed" >> "$summary"
run t1-versions-folder-never-hidden failed telefs-core "--test trash" the_versions_folder_can_be_kept_out_of_the_drive
git checkout -q -- crates

# no length check, no typo check, lower case refused, any password length, envelope not bound to the drive, a half read as the master key
echo "### r1-crypto: no length check, no typo check, lower case refused, any password length, envelope not bound to the drive, a half read as the master key"
git apply .proof/r1-crypto.patch || echo "r1-crypto||PATCH|applied|failed" >> "$summary"
run r1-crypto failed telefs-core "--lib" a_damaged_recovery_envelope_is_refused a_mistyped_recovery_key_is_refused a_recovery_key_is_written_in_groups_and_read_back_as_people_copy_it a_new_password_is_set_over_the_same_master_key_without_the_old_one the_recovery_key_alone_opens_its_envelope_and_no_other_key_does what_the_phone_keeps_is_read_back_and_a_half_is_not_the_master_key
git checkout -q -- crates

# with both required, the recovery key alone opens the envelope
echo "### r2-key-alone-opens-both: with both required, the recovery key alone opens the envelope"
git apply .proof/r2-key-alone-opens-both.patch || echo "r2-key-alone-opens-both||PATCH|applied|failed" >> "$summary"
run r2-key-alone-opens-both failed telefs-core "--lib" with_both_required_neither_the_key_nor_the_phone_opens_the_envelope
run r2-key-alone-opens-both failed telefs-android-bridge "--test recovery" with_both_required_neither_alone_is_enough
run r2-key-alone-opens-both failed telefs-agent "--test recovery" with_both_required_neither_alone_is_enough
git checkout -q -- crates

# a head drops the envelope it does not set, and an unencrypted one carries it
echo "### s1-head: a head drops the envelope it does not set, and an unencrypted one carries it"
git apply .proof/s1-head.patch || echo "s1-head||PATCH|applied|failed" >> "$summary"
run s1-head failed telefs-telegram "--lib" a_head_without_encryption_never_carries_a_recovery_envelope the_recovery_envelope_stays_in_the_head_until_it_is_taken_away
git checkout -q -- crates

# a secret is not wiped, the recovery key's length is not checked, versions are on by default
echo "### i1-wire: a secret is not wiped, the recovery key's length is not checked, versions are on by default"
git apply .proof/i1-wire.patch || echo "i1-wire||PATCH|applied|failed" >> "$summary"
run i1-wire failed telefs-ipc "--lib" a_secret_is_wiped_when_it_goes recovery_messages_cross_the_wire_and_keep_their_secrets version_requests_cross_the_wire_with_the_owners_defaults
git checkout -q -- crates

# the app lists the versions folder, and a setting is lost on the way in
echo "### b1-bridge-versions: the app lists the versions folder, and a setting is lost on the way in"
git apply .proof/b1-bridge-versions.patch || echo "b1-bridge-versions||PATCH|applied|failed" >> "$summary"
run b1-bridge-versions failed telefs-android-bridge "--test versions" versions_are_listed_restored_and_deleted_and_their_folder_is_not_listed the_settings_cross_the_bridge_unchanged
git checkout -q -- crates

# damaged data reads as on, an unencrypted drive is taken, removing does nothing, a dropped envelope stays dropped
echo "### br1-status-drive-remove-older: damaged data reads as on, an unencrypted drive is taken, removing does nothing, a dropped envelope stays dropped"
git apply .proof/br1-status-drive-remove-older.patch || echo "br1-status-drive-remove-older||PATCH|applied|failed" >> "$summary"
run br1-status-drive-remove-older failed telefs-android-bridge "--test recovery" a_damaged_envelope_is_refused_and_not_reported_as_on a_drive_without_a_password_has_nothing_to_recover removing_the_recovery_key_takes_it_out_of_the_channel an_older_release_that_drops_the_field_is_seen_and_undone
git checkout -q -- crates

# changing the password takes recovery out, and the key alone does not work on a phone with nothing kept
echo "### br2-change-password-new-phone: changing the password takes recovery out, and the key alone does not work on a phone with nothing kept"
git apply .proof/br2-change-password-new-phone.patch || echo "br2-change-password-new-phone||PATCH|applied|failed" >> "$summary"
run br2-change-password-new-phone failed telefs-android-bridge "--test recovery" changing_the_password_keeps_recovery a_new_phone_recovers_with_the_key_and_reads_the_files_as_they_are
git checkout -q -- crates

# trusting the phone publishes something, and a new password is called published without looking
echo "### br3-trust-published-and-unsent: trusting the phone publishes something, and a new password is called published without looking"
git apply .proof/br3-trust-published-and-unsent.patch || echo "br3-trust-published-and-unsent||PATCH|applied|failed" >> "$summary"
run br3-trust-published-and-unsent failed telefs-android-bridge "--test recovery" this_phone_alone_sets_a_new_password_and_publishes_nothing_of_it a_new_password_that_did_not_reach_the_channel_goes_with_the_next_sync
git checkout -q -- crates

# a requirement that did not reach the channel leaves the half on the phone
echo "### br4-half-left: a requirement that did not reach the channel leaves the half on the phone"
git apply .proof/br4-half-left.patch || echo "br4-half-left||PATCH|applied|failed" >> "$summary"
run br4-half-left failed telefs-android-bridge "--test recovery" a_set_up_that_does_not_reach_the_channel_leaves_nothing_on
git checkout -q -- crates

# recovery reports success without saving the new password
echo "### br5-password-not-saved: recovery reports success without saving the new password"
git apply .proof/br5-password-not-saved.patch || echo "br5-password-not-saved||PATCH|applied|failed" >> "$summary"
run br5-password-not-saved failed telefs-android-bridge "--test recovery" a_recovery_key_sets_a_new_password_without_the_old_one
git checkout -q -- crates

# the PC's backup takes the envelope out of the head
echo "### a1-backup-drops-recovery: the PC's backup takes the envelope out of the head"
git apply .proof/a1-backup-drops-recovery.patch || echo "a1-backup-drops-recovery||PATCH|applied|failed" >> "$summary"
run a1-backup-drops-recovery failed telefs-agent "--test recovery" a_head_written_by_the_phones_code_keeps_its_recovery
git checkout -q -- crates

# the PC's copy is never published again
echo "### a2-copy-never-put-back: the PC's copy is never published again"
git apply .proof/a2-copy-never-put-back.patch || echo "a2-copy-never-put-back||PATCH|applied|failed" >> "$summary"
run a2-copy-never-put-back failed telefs-agent "--test recovery" a_dropped_field_comes_back_and_a_removed_one_stays_removed a_set_up_cut_short_is_undone_by_the_next_backup
git checkout -q -- crates

# the key alone does not work on a PC with nothing kept, and trusting the PC publishes something
echo "### a3-new-pc-and-trust: the key alone does not work on a PC with nothing kept, and trusting the PC publishes something"
git apply .proof/a3-new-pc-and-trust.patch || echo "a3-new-pc-and-trust||PATCH|applied|failed" >> "$summary"
run a3-new-pc-and-trust failed telefs-agent "--test recovery" a_new_pc_recovers_with_the_key_and_reads_the_files_as_they_are this_pc_alone_sets_a_new_password_and_publishes_nothing_of_it
git checkout -q -- crates

# recovery does not save the new password, and a failed requirement leaves the half
echo "### a4-password-not-saved-half-left: recovery does not save the new password, and a failed requirement leaves the half"
git apply .proof/a4-password-not-saved-half-left.patch || echo "a4-password-not-saved-half-left||PATCH|applied|failed" >> "$summary"
run a4-password-not-saved-half-left failed telefs-agent "--test recovery" a_recovery_key_sets_a_new_password_without_the_old_one a_set_up_that_does_not_reach_the_channel_leaves_nothing_on
git checkout -q -- crates

# a removed drive leaves its secret behind, and a set-up during uploads is accepted without a word
echo "### a5-remove-and-uploading: a removed drive leaves its secret behind, and a set-up during uploads is accepted without a word"
git apply .proof/a5-remove-and-uploading.patch || echo "a5-remove-and-uploading||PATCH|applied|failed" >> "$summary"
run a5-remove-and-uploading failed telefs-agent "--test recovery" changing_the_password_keeps_recovery_and_giving_the_drive_up_forgets_it recovery_is_set_up_only_on_a_mounted_drive_with_nothing_uploading
git checkout -q -- crates

# changes decided by the stripped head, no unconfirmed key, a restart keeps the copy, disabling encryption drops the half
echo "### v1-review-a: changes decided by the stripped head, no unconfirmed key, a restart keeps the copy, disabling encryption drops the half"
git apply .proof/v1-review-a.patch || echo "v1-review-a||PATCH|applied|failed" >> "$summary"
run v1-review-a failed telefs-agent "--test recovery" a_dropped_field_does_not_let_this_pc_throw_its_half_away a_dropped_field_does_not_let_trusting_this_pc_overwrite_its_half a_key_nobody_said_they_wrote_down_is_reported_so a_restore_finished_by_a_restart_does_not_bring_a_removed_key_back turning_encryption_off_and_on_keeps_this_pcs_half
git checkout -q -- crates

# any half is taken as this PC's, a failing secret store loses the answer, nothing is said to be held
echo "### v2-review-b: any half is taken as this PC's, a failing secret store loses the answer, nothing is said to be held"
git apply .proof/v2-review-b.patch || echo "v2-review-b||PATCH|applied|failed" >> "$summary"
run v2-review-b failed telefs-agent "--test recovery" a_half_another_device_replaced_is_not_shown_as_this_pcs a_pc_that_cannot_keep_its_secret_still_shows_the_new_key this_pc_says_that_it_holds_half_of_a_recovery
git checkout -q -- crates

# this PC's copy is used whoever published the head
echo "### v3-replaced-key-opens: this PC's copy is used whoever published the head"
git apply .proof/v3-replaced-key-opens.patch || echo "v3-replaced-key-opens||PATCH|applied|failed" >> "$summary"
run v3-replaced-key-opens failed telefs-agent "--test recovery" a_key_replaced_on_another_device_no_longer_opens_here
git checkout -q -- crates

# a key made here and cut short is taken for another device's
echo "### v4-cut-short-counts-as-replaced: a key made here and cut short is taken for another device's"
git apply .proof/v4-cut-short-counts-as-replaced.patch || echo "v4-cut-short-counts-as-replaced||PATCH|applied|failed" >> "$summary"
run v4-cut-short-counts-as-replaced failed telefs-agent "--test recovery" a_replacement_cut_short_leaves_the_old_key_working
git checkout -q -- crates

# the whole list in one reply, the window's save resets the phone's rules, one temp switch takes both, the count is not raised, pages by position
echo "### av1-agent-versions: the whole list in one reply, the window's save resets the phone's rules, one temp switch takes both, the count is not raised, pages by position"
git apply .proof/av1-agent-versions.patch || echo "av1-agent-versions||PATCH|applied|failed" >> "$summary"
run av1-agent-versions failed telefs-agent "--lib" a_long_list_of_versions_is_sent_one_page_at_a_time saving_from_the_window_keeps_a_rule_it_cannot_show a_page_of_versions_with_older_ones_never_reads_as_the_last
run av1-agent-versions failed telefs-agent "--test lifecycle" earlier_versions_are_set_listed_restored_and_deleted_on_request the_next_page_of_versions_goes_on_where_the_last_one_ended
git checkout -q -- crates

# Close takes an unwritten key, no warning before requiring both, recovery always offered, a trusted PC asked for a key, an adopted drive not asked
echo "### u1-window-recovery: Close takes an unwritten key, no warning before requiring both, recovery always offered, a trusted PC asked for a key, an adopted drive not asked"
git apply .proof/u1-window-recovery.patch || echo "u1-window-recovery||PATCH|applied|failed" >> "$summary"
run u1-window-recovery failed telefs-ui "--lib" a_recovery_key_is_shown_once_and_stays_until_it_was_written_down requiring_both_warns_before_anything_is_sent a_forgotten_password_is_offered_only_when_recovery_is_set_up a_pc_that_is_trusted_needs_no_recovery_key a_password_that_does_not_open_an_adopted_drive_offers_recovery
git checkout -q -- crates

# the warning about requiring both has no button to go on
echo "### u2-window-no-confirm-button: the warning about requiring both has no button to go on"
git apply .proof/u2-window-no-confirm-button.patch || echo "u2-window-no-confirm-button||PATCH|applied|failed" >> "$summary"
run u2-window-no-confirm-button failed telefs-ui "--lib" password_recovery_dialogs_name_their_controls_and_warn_at_the_choice
git checkout -q -- crates

# Done says nothing, Quit closes the key, removing does not ask, the key is copied as text, no warning about the half
echo "### u3-window-review: Done says nothing, Quit closes the key, removing does not ask, the key is copied as text, no warning about the half"
git apply .proof/u3-window-review.patch || echo "u3-window-review||PATCH|applied|failed" >> "$summary"
run u3-window-review failed telefs-ui "--lib" done_says_the_key_was_written_down_and_takes_it_off_the_clipboard neither_the_tray_nor_a_sign_out_takes_an_unwritten_key_away removing_a_drive_asks_whether_this_pc_holds_half_of_its_recovery a_recovery_key_is_written_as_a_secret recovery_warns_before_a_half_is_destroyed_and_about_an_unconfirmed_key
git checkout -q -- crates

# an unconfirmed key is not said
echo "### u4-window-no-unconfirmed: an unconfirmed key is not said"
git apply .proof/u4-window-no-unconfirmed.patch || echo "u4-window-no-unconfirmed||PATCH|applied|failed" >> "$summary"
run u4-window-no-unconfirmed failed telefs-ui "--lib" recovery_warns_before_a_half_is_destroyed_and_about_an_unconfirmed_key
git checkout -q -- crates

# asking is doing, an old agent is a failure, one size choice for all drives, unchanged settings sent, an empty page stays, month before day, a lost agent leaves the window
echo "### u5-window-versions: asking is doing, an old agent is a failure, one size choice for all drives, unchanged settings sent, an empty page stays, month before day, a lost agent leaves the window"
git apply .proof/u5-window-versions.patch || echo "u5-window-versions||PATCH|applied|failed" >> "$summary"
run u5-window-versions failed telefs-ui "--lib" a_version_is_restored_or_deleted_only_after_asking an_older_agent_is_told_apart_from_a_failure the_size_difference_is_chosen_for_each_drive version_settings_are_sent_only_when_saved versions_are_read_a_page_at_a_time a_date_is_written_the_way_the_language_writes_it versions_that_cannot_be_read_do_not_stay_loading
git checkout -q -- crates

# rows not named for a screen reader, no sign on a difference, no warning when turning on
echo "### u6-window-versions-screen: rows not named for a screen reader, no sign on a difference, no warning when turning on"
git apply .proof/u6-window-versions-screen.patch || echo "u6-window-versions-screen||PATCH|applied|failed" >> "$summary"
run u6-window-versions-screen failed telefs-ui "--lib" each_version_shows_its_date_and_can_be_restored_or_deleted the_size_difference_has_a_sign_as_well_as_a_colour turning_versions_on_warns_before_it_is_saved
git checkout -q -- crates

# the window as before its review
echo "### u7-window-pc-review: the window as before its review"
git apply .proof/u7-window-pc-review.patch || echo "u7-window-pc-review||PATCH|applied|failed" >> "$summary"
run u7-window-pc-review failed telefs-ui "--lib" a_list_that_shrank_goes_straight_to_its_last_page a_restore_or_delete_that_failed_reads_the_list_again the_versions_folder_switch_is_saved_on_this_pc the_versions_window_closes_when_its_drive_is_unmounted the_versions_folder_is_shown_until_switched_off a_version_number_field_takes_digits_only another_page_of_versions_starts_at_its_top asking_about_a_version_keeps_the_keyboard_on_its_row
git checkout -q -- crates

echo "### summary (take-back|package|test|expected|got)"
cat "$summary"
echo "### not as expected"
awk -F'|' '$4 != $5' "$summary" | tee "$logs/unexpected.txt"
test ! -s "$logs/unexpected.txt"
