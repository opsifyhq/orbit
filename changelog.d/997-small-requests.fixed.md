- Testing a GitHub connection without a base URL checks api.github.com, where its runs go.
  The test said that the base URL was missing and marked the connection as failed (#997).
- A NUL character in a price list, a verdict, a recovery decision or an A2A message is
  refused with a message. It ended in a storage error (500) (#997).
- Importing a `SKILL.md` with a name of more than 120 characters is refused. The skill was
  created and could then not be saved (#997).
- An export fails when the name of a connection, agent, setup or variable set cannot be read.
  The file was written without that reference, and nobody was told (#997).
- The Connections page no longer says that GitLab and Telegram have webhooks: ORBIT receives
  none (#997).
