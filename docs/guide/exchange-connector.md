# Exchange on-premises connector (EWS)

The Exchange connector reads, files and sends mail on an on-premises Exchange server
through EWS. It is for environments without Microsoft Graph; Exchange Online is not the
target.

## Requirements

- Exchange Server reachable over **HTTPS**.
- EWS enabled, usually at `https://<server>/EWS/Exchange.asmx`.
- **Basic authentication** enabled for EWS and a dedicated service account, or **NTLM**
  when Basic is disabled.
- The certificate chain and hostname must validate. An internal CA can be supplied through
  the same global CA bundle as the rest of ORBIT (`SSL_CERT_FILE`,
  `REQUESTS_CA_BUNDLE` or `NODE_EXTRA_CA_CERTS`).
- A dedicated mailbox the service account may read. Do not use a personal mailbox.

## Create a connection

1. Open **Connections → New connection** and choose **Exchange on-premises**.
2. Enter the EWS URL and mailbox address.
3. Set `allowedFolders` (empty means `inbox` only) and optionally lower `maxResults` or
   `maxAttachmentBytes`. An entry is a well-known name (`inbox`, `sentitems`, `drafts`,
   `deleteditems`, `outbox`; any case) or an EWS folder id (for the archive too), which is
   case-sensitive. Separate entries with commas.
4. Enter the credential as write-only JSON:

```json
{
  "domain": "EXAMPLE",
  "username": "svc-orbit",
  "password": "…"
}
```

`domain` is optional. When set and the username is not already `DOMAIN\user` or a UPN, ORBIT
uses `DOMAIN\user` for EWS Basic auth.

Set `config.authMode` to `"ntlm"` when the server rejects Basic auth. NTLM uses the same
domain/username/password credential, HTTP/1.1 and curl inside the API/worker image. Test
it against your own Exchange server before you rely on it. curl reads no
`~/.curlrc`, uses no proxy and connects only to the addresses the outbound policy checked. The target
mailbox is sent as `X-AnchorMailbox`, which Exchange uses for delegate-access routing.

`config.accessType` controls mailbox semantics:

- `delegate` (default): the credential is a delegate that can open `mailbox`; the target
  mailbox is selected through `X-AnchorMailbox`, not a `<Mailbox>` element in the folder id.
- `impersonation`: ORBIT sends the `ExchangeImpersonation` header; requires
  `ApplicationImpersonation` for the service account.
- `own`: `mailbox` is the authenticated account's own mailbox; no target mailbox element is
  added.

For the common on-prem Exchange setup tested with Python `access_type=Delegate`, use
`accessType: "delegate"` and `authMode: "ntlm"`.

5. Allow only the capabilities the agent needs:
   - `mail.search`
   - `mail.get`
   - `mail.attachments.get`
   - `mail.send` (only on a send binding; see below)
   - `mail.reply`
   - `mail.forward`
   - `mail.mark_read`
   - `mail.move`

Use **Test connection** to verify DNS/TLS, authentication and EWS access.

## Tool behaviour

- `mail.search` searches by subject substring in an allowed folder and returns message ids,
  subjects, senders, received times and previews.
- `mail.get` returns the text body, the To and Cc recipients (`to`, `cc`) and attachment
  metadata. An attachment has the `kind` `file` or `item`; an `item` is an attached message.
- `mail.attachments.get` returns the attachment as base64, capped by
  `maxAttachmentBytes`; a larger attachment is refused before it is downloaded where EWS
  reports its size.

`mail.get`, `mail.reply`, `mail.forward`, `mail.mark_read` and `mail.move` act only on a
message in one of the allowed folders: the connector looks up the message's folder first
and refuses any other message, whatever item id the agent sends. `mail.attachments.get`
takes only an attachment id and is not yet bound to a folder.

`mail.send`, `mail.reply` and `mail.forward` are external side effects. Give them their
own send connection/binding with a recipient allowlist; a read-only binding cannot send.
`mail.reply` reuses the original sender and subject; with `replyAll` it also sends to the
original To recipients and copies its Cc recipients, but leaves out the connection's own
mailbox. `mail.forward` carries the original
attachments and is refused when one is larger than `maxAttachmentBytes` or is an attached
message. `mail.send` accepts attachments as `{name, contentType, contentBase64}` up to
25 MiB total.

The recipient list accepts exact addresses (`ops@example.com`), domain wildcards
(`*@example.com`) and the explicit global wildcard `*` (any recipient). `*` still requires
the normal approval/autonomy rules and is shown as a warning in the connection form.

`mail.mark_read` and `mail.move` are bounded write capabilities for a 24/7 mailbox loop.
Both act on a message in an allowed folder, and `mail.move` moves it only into an allowed
folder. A loop can search with `unreadOnly`, process a message, then mark it read or move
it to a processed folder. That last step is what prevents the same message being handled
repeatedly.

To tell people a run has ended, use an email (SMTP) notification, not this connector.

## Security limits

- Basic authentication is sent only over HTTPS.
- Kerberos (SPNEGO) is not implemented. With the default `authMode` `basic`, a server that
  rejects Basic auth returns a readable authentication error; ORBIT does not fall back to
  NTLM or plaintext. Set `authMode: "ntlm"` for such a server.
- The EWS host goes through ORBIT's outbound policy before every request.
- The worker receives the connection credential only for the run that uses it; it is never
  put in execution events or audit data.
- Incoming mail is untrusted input. Folder and mailbox allowlists are enforced by the
  connector, not by the agent prompt.
