- The Exchange connector keeps the case of EWS folder ids in `allowedFolders` and in
  `mail.search` and `mail.move`; only well-known names such as `Inbox` match in any case.
  It used to lower-case every folder, so an id never matched its folder. A folder in a
  search is now XML-escaped as it already was for a move.
- When the API applies the JetStream size cap and duplicate window to an existing stream,
  it keeps the stream's other settings, such as replicas and retention age. It used to
  reset them to the defaults.
- A worker launch fails with an error naming the variable when the profile's stored env
  is not a map of names to strings, which releases before #203 could store. The launcher
  used to drop all of that profile's env without a word. **Upgrade:** a profile saved
  before #203 with such env now fails to launch; save it again with string values (an
  update no longer keeps a stored value that is not a string).
- The OpenCode adapter writes a platform provider's headers under `options.headers` in
  `opencode.json`. They used to be written as top-level provider options, which OpenCode
  does not send as headers, and a header named like an option (`baseURL`) replaced that
  option.
