# Profile and local identity

Settings → Profile is the app's identity and usage page. Space has no account
in this build: the profile *is* the person at this computer, renamed and
pictured here, plus the token activity the local engine has recorded.

## Identity

- The default name is the operating system's user name
  (`profile::os_user_name`), with `Local` as the fallback when the OS gives
  nothing.
- A renamed profile stores only an **override** in `ui-settings.json`
  (`profile_name`). Clearing the name removes the override and returns to the
  OS name; the saved event carries `name: None` in that case.
- The avatar is a bounded copy under `{data_dir}/profile/` (4 MB maximum, image
  types only). Removing the picture deletes that copy. Without a picture the
  avatar is drawn from the name's initials.
- The sidebar footer draws the same avatar, so the identity is consistent
  between the page and the app chrome.

## The header card

The header shows a 64px avatar, the name and a stat bar. The corner holds one
28×28 icon action: a pen that starts editing, or a check that saves. While
editing, an edit badge appears on the avatar: it opens a picture picker, or
stages removal when a picture exists. A share action (when not editing) opens
the activity card dialog.

The name editor is the same inline pattern as Connect's device rename: a
single-line `ComposerInput` (21px type on a 28px line) laid invisibly over the
text the page draws itself. The page draws the name, wrapping and centering it
by measured width, and draws the caret from the input's own blink state -
solid while typing, half-period blinking when idle. Enter submits; long names
wrap onto multiple rows rather than clipping.

## Usage and activity

Usage is aggregated by the engine's local `UsageStore` and streamed over
`WatchUsageSummary` (with the local UTC offset so days match the user's
calendar), so figures update as turns finish. The page shows:

- five figures: lifetime tokens (with input/output split), peak day, total
  prompts, current streak and longest streak;
- an activity heatmap of daily tokens, one column per week, with month labels
  spaced so they never overlap;
- a per-model breakdown with each model's share of the total.

If the running engine predates `WatchUsageSummary`, the page says the engine
doesn't track usage yet and asks for a restart instead of showing zeros.

## Sharing

The share action composes an activity card from the current name, avatar,
summary and theme off the UI thread, renders it to a PNG, and opens a dialog
with the picture. From there it can be copied to the clipboard or saved through
the system save dialog (`space-activity.png` suggested). The dialog reports
where the file was saved, or the write error.

## Where it lives

| Part | Code |
| --- | --- |
| The page, editing, share dialog | `crates/ui/src/settings/profile.rs` |
| Name/avatar helpers and storage | `crates/ui/src/profile.rs` |
| Activity card rendering | `crates/ui/src/share_card.rs` |
| Usage aggregation and the RPC stream | engine `UsageStore` / `WatchUsageSummary` |
| Persisted settings (`profile_name`, avatar file name) | `ui-settings.json`, `{data_dir}/profile/` |
