- A notification, or a GitHub, GitLab or X write by an agent, that is answered with a 301,
  302 or 303 redirect now fails with that status. ORBIT followed the redirect with a read
  and reported the write as done, although nothing was sent (#997). **Upgrade:** when a
  connection's base URL or a webhook URL redirects, for example from `http` to `https`,
  set the final address. Reads still follow such a redirect.
