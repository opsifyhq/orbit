- Work source polls (#699 follow-up):
  - A poll asked for now waits while another poll holds the team's lock, instead of
    returning without polling.
  - Holding the lock, a poll reads the team again and decides from that row, so a
    scheduled pass no longer polls a team another poll has just finished, or scans from a
    stale page.
