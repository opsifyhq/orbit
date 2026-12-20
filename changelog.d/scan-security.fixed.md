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
- The Exchange connector reads text with `&`, `<` or a character reference whole. A
  subject such as `Q & A` used to read back as `A`, a body was cut at the first such
  character, and `mail.reply` and `mail.forward` sent the cut text. S3 listings had the
  same fault: a key `orbit/a&b.txt` was listed as `b.txt`.
- `mail.get` (and so `mail.forward`) reads a message that has attachments but no body
  text. It used to fail with "EWS returned no message".
- `mail.search`, `mail.attachments.get` and the connection test report an error that EWS
  returns with HTTP 200 (`ResponseClass="Error"`), such as a configured folder that no
  longer exists. A search used to return no messages and an attachment that was gone an
  empty file.
- `mail.get` reports To and Cc recipients apart (`to` and a new `cc` field); Sender,
  ReplyTo and Bcc addresses are no longer listed under `to`. A reply to all goes to the
  sender and the To recipients, with the Cc recipients on Cc.
- The Exchange connector looks up configured folder ids in `allowedFolders` with
  GetFolder as it does well-known names, and compares the ids EWS returns. A message was
  refused when EWS reported its folder in another id form than the one configured.
- The worker bootstrap's Compose snippet sets `cpus` and `mem_limit` in the form Docker
  reads (`0.5`, bytes), as the `docker run` command already did. It used to print the
  Kubernetes quantities (`500m`, `256Mi`), which Compose refuses.
- The Kubernetes connector's list tools ask for at most 500 items per request and read
  the arguments `limit` (1 to 500) and `continue` (the token the API server returns in
  `metadata.continue`); the tool schemas agents see do not list them yet. An answer larger than 8 MiB is refused with a hint to narrow the
  query instead of being read whole. An error page that is not JSON is reported by its
  HTTP status, for a tool and for the connection test; it used to read as "invalid
  Kubernetes response".
- A Claude Code run reports every block of a stream message: text before a tool call and
  every tool call of a message, and every tool result of a message, each with the id of
  its call (`toolUseId`). Only the last tool call or result of a message used to be
  reported, and its text was dropped from the events.
- When run input is too large for the prompt, a shortened value's marker counts the bytes
  left out of the original value. A value shortened twice used to report only the bytes
  removed the second time, and shortening kept re-reading the whole input up to 64 times
  when it could not get any shorter.
- The mock harness applies `stepDelayMs` (the pause before each of its three steps, 50 ms
  when unset). The setting was accepted and validated but never read. The seeded demo
  agents set 120 ms, so their mock runs take about a fifth of a second longer.
