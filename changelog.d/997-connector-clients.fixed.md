- Kubernetes `pods.logs` returns the newest lines of a log that is larger than
  `maxLogBytes`; it returned the oldest of the requested lines. A pod inventory of exactly
  500 containers no longer fails: it is stored as an incomplete inventory (#997).
- An S3 copy that the server answers with 200 and an error in the body is reported as
  failed, with an unknown outcome. An S3 endpoint with a path, a query or a fragment is
  refused when you save the connection or notification; ORBIT dropped that part without
  saying so. What is saved already keeps working as before (#997).
- An Exchange reply to all leaves out the connection's own mailbox, so an agent no longer
  gets its own reply as new mail. The `mail.send` tool now tells the agent how to pass
  attachments (#997).
- The GitHub tool `issues.list` filters on labels such as `kind/bug`, `type: bug` and `c++`.
  It dropped the special characters, so the filter found nothing or was left out (#997).
- GitHub, GitLab and X: a successful answer that cannot be read, such as the login page of a
  proxy, is an error. The agent was told that the list was empty (#997).
- The list tools of GitHub and GitLab take a `page` and answer `more: true` when there can
  be another page of 20. `issues.list` on GitHub no longer counts pull requests as issues
  (#997).
