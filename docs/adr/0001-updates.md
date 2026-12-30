# Updates come from GitHub releases and use the installer

Oxide updates itself from the releases of its public GitHub repository, with
the same installer people download by hand.

- **No token, no server of our own.** The repository is public, so the app can
  ask GitHub's API without signing in. A token in the app could be read by
  anyone. Requests go through Windows' `curl.exe`, so Oxide needs no TLS code.
- **The windows share one answer.** Every window is a process; without a shared
  `updates\latest.json` each would ask, and GitHub allows 60 questions an hour
  for a network.
- **The checksum comes from GitHub.** Oxide runs an installer only if its
  SHA-256 is the one GitHub's API gives, and downloads only from this
  repository's releases. This guards against damaged or swapped downloads,
  not against someone who can publish releases: the installer isn't signed.
- **A helper starts the installer suspended.** Oxide should close as soon as
  the installer has started, but the installer must not run into an open
  `oxide.exe`. So a copy of Oxide starts it suspended, reports that, waits
  for every Oxide process to end, then lets it run. The helper also brings the
  windows back, the old version if the installer failed. The installer's own
  "restart applications" can do neither.
- **An update never asks about unsaved changes.** They are kept as drafts and
  come back, as after a crash. Only programs running in terminals are asked
  about, because they can't be brought back.
