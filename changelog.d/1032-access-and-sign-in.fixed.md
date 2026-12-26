- With several connections of one code host, `gh` and `glab` in a run get the token and the
  host of the same connection. See
  [Command-line tools](docs/guide/cli-tools.md).
- A connection whose status is expired or revoked no longer gives its credential to a run.
- A person can be deactivated when their custom role is gone or no longer licensed.
- A person who was added in advance can sign in through single sign-on when "Create users on
  first sign-in" is off, and their name is taken from the identity provider.
- Saving a sign-in setting keeps team mappings that come from the environment.
- Self-learning and auto mode can be switched off when their provider is disabled or gone.
- The list of API tokens says whose a token is when it is not your own, and when it expired.
- An approval names who started the run only to people who may see that, and an event stream
  ends when its reader loses access.
