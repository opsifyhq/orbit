- A notification, a GitHub, GitLab or X write by an agent, or a comment or label that ORBIT
  puts on a source issue, now fails when the answer is a 301, 302 or 303 redirect. ORBIT followed the redirect with a read
  and reported the write as done, although nothing was sent (#997). **Upgrade:** when a
  connection's base URL or a webhook URL redirects, for example from `http` to `https`,
  set the final address. Reads still follow such a redirect.
