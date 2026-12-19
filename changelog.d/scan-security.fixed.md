- The Exchange connector keeps the case of EWS folder ids in `allowedFolders` and in
  `mail.search` and `mail.move`; only well-known names such as `Inbox` match in any case.
  It used to lower-case every folder, so an id never matched its folder. A folder in a
  search is now XML-escaped as it already was for a move.
- When the API applies the JetStream size cap and duplicate window to an existing stream,
  it keeps the stream's other settings, such as replicas and retention age. It used to
  reset them to the defaults.
