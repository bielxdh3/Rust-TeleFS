# Design: recover a drive whose password was forgotten (2.2)

## Today

A random 256-bit master key encrypts the files. It is wrapped under the password (Argon2id and
XChaCha20-Poly1305) and published in the drive's head as `key_envelope`. Without the password the
files cannot be read.

Recovery means setting a new password without the old one. The master key stays the same, so no
file is uploaded again. Both methods are off until set up, and every set-up needs the current
password.

## Methods

| Method | Secret | Where it is |
|---|---|---|
| Recovery key | 256 random bits | written down by the person; never stored by the app |
| This phone | the master key itself | the app's secret store, encrypted by an Android Keystore key; never published |
| Both required | 256 bits on the phone and 256 bits in the recovery key | the phone keeps only its half |

**Recovery key.** The head gets an optional field, `recovery`: the master key sealed with a key
derived from the recovery key (BLAKE3 key derivation; the input is random, so no slow hashing is
needed). The drive's channel id is authenticated with it. It is written as 14 groups of 4
characters from an alphabet without I, L, O and U (reading I or L as 1, and O as 0). The last group
is a check over the other 13.

**Both required.** The sealing key is derived from the recovery key *and* the phone's half
together. There is no envelope that only one of them opens, and the phone no longer holds the
master key. Turning it on makes a new recovery key, which never had an envelope of its own.
Turning it off makes another one, as the app does not know the current key and cannot seal it
alone. While it is on, neither method can be removed by itself: turn the requirement off first.

## What each protects against

| | Recovery key | This phone | Both required |
|---|---|---|---|
| Forgotten password | yes | yes | yes, with the two |
| Lost or reset phone | yes | no | **no: recovery is lost** |
| Lost paper | no | yes | **no: recovery is lost** |
| Someone who finds the paper | reads the drive if they also reach the channel | nothing | nothing without this phone |
| Someone who takes the unlocked phone | nothing | can set a new password and read the drive | nothing without the paper |
| Someone who reads the channel only | nothing | nothing | nothing |

None of them protects against a compromised phone (the master key is in memory while the drive is
open), against losing the Telegram account or channel, or against an app password the phone was
told to remember: a remembered password opens the drive, and changes it, whatever is set here.

## Older messages in the channel

Replacing or removing a recovery key, or turning "require both" on, publishes the head twice, so
that the head that had the old envelope is deleted. The old key is still not harmless:

- a copy of an old head (forwarded, exported or saved by someone with access to the channel) keeps
  the old envelope, and the old recovery key still opens it;
- Telegram keeps deleted channel messages in the admins' recent actions log for a while;
- deletion is not retried if it fails, and if the second publication fails, the old head stays
  until the next one.

The master key does not change, so a person who has an old recovery key *and* an old envelope can
still read the drive. Destroy the old paper. Only a new drive gets a new master key.

The phone's secret store overwrites its entry; the flash memory underneath may keep old blocks,
encrypted by the Keystore key.

## Publishing

- Only the phone that publishes the drive's head can set recovery up (as with a password change).
- A release that knows the field keeps it when it publishes a head, as with the password hint.
- An older release drops it. The app reads the head to say what is on, so it reports it as off.
  The phone keeps a copy of the envelope and publishes it again when the head is its own. A head
  somebody else published is never replaced.
- A recovery key is tried on the head's envelope, then on the phone's copy. Over another device's
  head the copy is not used, so a key removed or replaced there stays so. With the channel out of
  reach the copy is all there is, and it is used.
- Setting up publishes before it records anything as done. If it is cut short, the next sync
  publishes what was there before, so a key that was never shown does not stay on.

## Setting the new password

1. Open the master key with the recovery key, the phone, or both.
2. Wrap it under the new password and save it on the phone (one file, written aside and renamed).
3. Publish it in the head.

Stopped before 2, the old password still opens the drive; after 2, the new one does, and the next
sync does step 3. On a phone that does not publish the drive (reinstalled, or a computer publishes
it), step 3 cannot happen: the new password works on this phone only, and the recovery key keeps
working everywhere it did.

## On a PC

The PC has the same three methods, with the envelope and the secret in the same format: "this
phone" reads "this PC", and its secret is in the agent's DPAPI store. The settings are on the
card of a mounted drive, and "Forgot the password?" is where a password is asked for.

- Setting up needs the drive mounted, its password, nothing left to upload, and no newer head
  from another device (a PC that syncs the drive follows it first).
- The PC's copy is published again only over a head this PC posted (an older release on the same
  PC drops the field). Over a head it only followed through sync, the copy follows that head, so
  a key removed on another PC stays removed. Such a head's key also decides what opens here: the
  copy is not tried against it, except for a key this PC made and was cut short on.
- What a change may do is decided by what the next backup will publish, not by a head that lost
  the field meanwhile.
- The PC remembers (as hashes) which envelopes were sealed with its half. A half that another
  device has replaced is not reported as this PC's, and is not used to make a new key.
- A new key is reported as unconfirmed until the window says it was written down, so that an
  answer lost on the way does not read as a key somebody has. The window takes the key off the
  clipboard when done, and keeps it out of Windows' clipboard history and cloud.
- Restoring the drive's list from the channel, or turning encryption off, drops the copy.
- The new password is in use at once; the channel gets it with the drive's next backup. A drive
  added from another device can be recovered too, before it was ever unlocked there.
- Signing out and turning encryption off forget a PC that is trusted alone. A half stays: it
  opens nothing by itself. Removing the drive from the PC forgets either one, so with both
  required, recovery is lost: the window warns before it.

## Errors

| What happened | Code |
|---|---|
| mistyped recovery key (the check group does not match) | `invalid_name` |
| wrong key, wrong password, or a new password under 6 characters | `bad_password` |
| the method needs this phone and it has nothing to give | `key_unavailable` |
| no recovery key is set up for the drive | `not_found` |
| damaged or unknown envelope | `integrity` |
| set-up on a phone that does not publish the drive | `read_only` |
| set-up while files are still uploading; removing one method while both are required | `wrong_state` |
