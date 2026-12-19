- A worker profile can no longer set the variables the worker launcher sets for its
  workers, such as `ORBIT_API_URL`, `ORBIT_WORKER_TOKEN` and `ORBIT_WORKER_ID`. On
  Kubernetes a profile value used to replace the launcher's, so a profile could send a
  launched worker and its token to another host. The API refuses these names when a
  profile is saved, the launcher refuses them at launch, and in a worker pod the
  launcher's entries now follow the profile's. **Upgrade:** a stored profile that sets
  one of these names (also `HOME` or `ORBIT_WORKSPACE_ROOT`) fails to launch, with an
  error naming the variable, until the variable is removed from it. Such a profile can
  still be edited: an edit that keeps its env (the web form sends every stored name)
  keeps the variable, and saving the env without it removes it. A new value for one of
  these names is refused.
- The OpenCode and Pi adapters refuse a session to resume that is not a session id
  (letters, digits, `-` and `_`, starting with a letter or digit), as the Claude Code
  adapter already did. The caller of the API supplies it, and the CLI read a value such
  as `--auto` as a flag of its own, which turned on OpenCode's auto-approval at an
  autonomy level that must not have it.
- The Exchange connector checks the EWS address against the outbound policy it was
  given, not one read from the environment again, and an NTLM call pins curl to the
  addresses that passed the check, so a second DNS answer cannot move it to another
  host.
- `orbit-license-cli keygen` no longer replaces an existing key file, and it creates the
  file readable by its owner only from the start. It used to truncate an existing signing
  key and create the new file world-readable before narrowing its mode.
- The worker launcher compares its bearer token in constant time and refuses to start
  when `ORBIT_LAUNCHER_TOKEN` is empty. With an empty token it used to accept any request
  that sent an empty bearer. **Upgrade:** set a non-empty `ORBIT_LAUNCHER_TOKEN` on the
  launcher and the API.
- Boolean auth settings (`ORBIT_OIDC_REQUIRE_VERIFIED_EMAIL`, `ORBIT_ALLOW_API_TOKENS`,
  `ORBIT_DEV_AUTH_ALLOW_ANONYMOUS` and the other OIDC switches) are read in any case,
  and also accept `on`/`off`. A value such as `True` used to read as `false`, which
  switched verified-email checking off. **Upgrade:** the API refuses to start, naming
  the variable, when one of them holds anything else, and also when one is set but
  empty: a blank value used to read as `false` (so `ORBIT_DEV_AUTH_ALLOW_ANONYMOUS=`
  required the dev token and `ORBIT_ALLOW_API_TOKENS=` turned API tokens off). Set such
  a variable to `false` or remove it to use its default.
- The outbound address policy judges a NAT64 (`64:ff9b::/96`) or 6to4 (`2002::/16`)
  address as the IPv4 address it carries, as it already did for IPv4-mapped addresses.
  `64:ff9b::7f00:1` (loopback) or the metadata address in such a form used to pass.
- The Exchange connector's `mail.get`, `mail.reply`, `mail.forward`, `mail.mark_read` and
  `mail.move` act only on a message in one of the connection's `allowedFolders`. Before,
  only `mail.search` and the move target were checked, so an item id learned elsewhere
  reached any message in the mailbox. `mail.attachments.get` takes only an attachment id
  and is not yet bound to a folder.
- Debug output of a newly issued API or worker token, and of a launcher request, no longer
  prints the token or the worker-profile env values.
- A Docker worker launch fails, naming `resources.limits.cpu` or `resources.limits.memory`,
  when the profile's stored limit does not parse, and the bootstrap snippet returns a
  validation error for it. Both used to leave out `--cpus` or `--memory`, so the worker
  ran without that limit. **Upgrade:** a profile with such a stored limit fails to launch
  on Docker until it is saved with a valid quantity.
- The OpenCode, Pi and Claude Code adapters refuse a value that starts with `-` where it
  follows a flag as an argument of its own: the OpenCode agent and model, the Pi model,
  thinking level and skills, and the Claude Code model and allowed tools. An agent's
  harness settings could hold `--auto` as its OpenCode agent, which the CLI read as its
  own flag and so turned on auto-approval at an autonomy level that must not have it.
  Saving such settings now reports the field.
- The Exchange connector refuses an attachment over `maxAttachmentBytes` by the size EWS
  reports before it downloads or decodes it (`mail.forward` checks every attachment
  first), and it reads at most about that much of an attachment answer and at most
  32 MiB of any other answer. It used to read and decode the whole answer first.
- An NTLM call runs curl with `-q` (no `~/.curlrc`), without a proxy, and with only
  `PATH` and the CA bundle variables in its environment. A curlrc or a proxy variable
  such as `HTTPS_PROXY` could send the call around the addresses the outbound policy
  checked. **Upgrade:** NTLM connections no longer go through a proxy set in the
  environment.
- The OpenCode adapter writes a repository's own `AGENTS.md` under a heading that marks
  it as untrusted repository guidance that does not override ORBIT's instructions, and
  writes that heading once when it rewrites the file in the same workspace. ORBIT's
  section no longer names a fixed list of GitHub tools; the tools come from the bindings.
