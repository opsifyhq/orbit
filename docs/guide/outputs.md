# Notifications

A notification tells people when a run has ended. ORBIT sends a short message with the
result to Slack, Mattermost, Telegram, email, an S3 bucket or a webhook of your own. Open
**Connections** in the sidebar and choose the **Notifications** tab (`/outputs`). Creating, changing and
testing notifications needs `settings:write`.

A notification only reports. Nobody can approve or steer a run by answering it. The API
calls a notification an output.

## Create a notification

1. Open **Notifications** and choose **New notification**. The form shows one
   section at a time.
2. **Destination**: pick Slack, Mattermost, Telegram, Webhook, S3 or Email (SMTP). Enter a
   **Name** and the destination's credential: an incoming webhook URL, a bot token, S3
   keys or an SMTP user name and password. The credential is write-only. A webhook URL
   is shown while you type it, with **Hide** next to the field for when someone is
   looking on; after you save, it is not shown again. Tokens and passwords stay masked.
3. **Trigger**: choose **Every agent**, several agents or **One agent team**, and which
   results send a message: succeeded, failed, cancelled. **Waits for approval** sends one
   when an action needs a decision ([Approvals](approvals.md#hear-about-it-elsewhere)).
4. **Message**: add an optional note. The section shows an example of the message.
5. Choose **Create notification**.
6. On the notification's page, choose **Send test** and check that the message arrives.

If the save is refused, the reason sits at the field it is about. "This address is not
allowed from this installation" means the installation's outbound policy refuses the
host: the person who runs the installation can allow it, as described in
[An address is refused by the outbound policy](troubleshooting.md#an-address-is-refused-by-the-outbound-policy).

A notification for every agent can only be created by an owner or admin who also has
`settings:write`. In practice that is an Owner.

## See whether it works

The Notifications list shows each one as **On**, **Failing**, **Off** or **Cannot send**.
A notification's page lists **Recent deliveries** with the result of each. Runs that end
while a notification is off are not sent later.

When **Send test** fails, the page shows "The test message did not arrive" with the
reason and what to check, and the status reads **Test failed** in place of **On**. The
message stays until you dismiss it or **Send test again** succeeds. A test is not kept in
Recent deliveries, so the status goes back to the last real delivery when you reload.

You can also start from an agent or agent team page: **Add notification** opens the studio
with that agent or team chosen, and **Link existing** attaches one you already have. A
notification sends for agents or for one agent team. When linking would take it away from what
it sends for now, the dialog says so first. An agent's page also lists the notifications for
every agent.

## Reference

The rest of this page is reference: each destination in detail, the API and how delivery
works.

Notifications deliver an execution result after it reaches a terminal state. Manage them under
**Connections → Notifications** (or via the API below).

### UI

Agent and Agent Team detail pages show their linked notifications, an **Add notification** link that
opens the **New notification** form with that agent/team preselected, and **Link existing** to attach an
already configured notification. On **Start work**, **More options → What happens
after?** ([Start work](start-work.md)) lists the enabled notifications that apply to the selected
agent or team before the run is created.

**Notifications** lists every notification with whether it will send: **On**, **Failing** (its last
message was refused or gave up), **Off**, or **Cannot send** (no credential or no events),
and how its last delivery went. **New notification** opens the form:

- **Destination**: Slack, Mattermost, Telegram, Webhook, S3 or Email (SMTP), a name, and
  the destination credential (incoming webhook URL, Telegram bot token, S3 access-key JSON,
  or SMTP username/password; write-only — leave it empty when editing to keep the stored one).
- **Trigger**: every agent, several agents, or one agent team, and which results send a
  message (succeeded, failed, cancelled). Agent and team targets are stored separately;
  selecting several agents sends one message per selected agent run.
- **Message**: an optional note added under the run summary, an example of the message, and
  whether the notification is on.

For Telegram, the form also asks for a numeric **chat id** and an optional numeric
**message thread id** (forum topic). The bot token is password-masked and write-only; the chat
id and topic id are returned by the API so they remain editable.

`/outputs/new?agent=<id>` or `?team=<id>` starts with that agent or team chosen. The notification
page has **Send test** (a test message, with the note), **Edit**, and **Turn off/on** and
**Delete** under ⋯. Runs that finish while a notification is off are not sent later.

Creating, changing, deleting and testing notifications needs `settings:write`.

### S3 object storage

An S3 notification uploads the rendered run text (the same summary plus template note) to
Amazon S3 or RustFS. Configure the provider, bucket, optional key prefix, endpoint,
region and path-style toggle. The endpoint is only the scheme, host and port, without a
path. The object key is `<keyPrefix><deliveryId>.txt`, so a retry
overwrites the same object instead of creating a duplicate.

A notification writes only to the bucket it names: that bucket is its allowlist, so there is no
separate `allowedBuckets` to fill in. Saving an S3 notification without a valid bucket (or with an
`allowedBuckets` list that leaves the bucket out) is refused with a validation error. A
delivery that S3 refuses for a permanent reason (403 access denied, 404 no such bucket, or
an endpoint the outbound policy blocks) fails at once instead of being retried; 5xx, 429
and network errors are retried like other notifications.

The credential is write-only JSON:

```json
{ "accessKeyId": "…", "secretAccessKey": "…", "sessionToken": "optional" }
```

Amazon S3 uses its regional endpoint and virtual-hosted addressing by default. RustFS
normally needs an explicit `endpoint` and `pathStyle: true`. The same account can also be
used as an **S3 / object storage** connection for agent tools
(`buckets.list`, `objects.list`, `objects.get`, `objects.put`, `objects.delete`,
`objects.copy`). An empty bucket allowlist denies every operation. Matching is exact,
except that the single entry `*` allows every bucket the credential can reach; `orbit-*`
is not a pattern. `buckets.list` shows only allowed buckets, or all visible buckets with
`*`. Object keys and `objects.list` prefixes must stay inside the configured prefix; keys
with `.` or `..` segments, backslashes or control characters, or over 1024 bytes are
refused. `objects.list` returns 100 objects per page with `truncated` and a
`nextContinuationToken`. `maxObjectBytes` caps reads and writes. `keyPrefix` still applies
to every bucket.

### Email (SMTP)

An email notification sends the rendered run text as a plain-text message. Configure the SMTP
host, port, security mode (`starttls`, `tls` or `none`), from address, recipients, optional
Cc/Bcc and subject.

TLS is required by default: `starttls` (port 587) or `tls` (SMTPS, port 465). Choose
`none` only for an explicitly trusted local relay. The server certificate is always
validated; custom roots come from the same `SSL_CERT_FILE`, `REQUESTS_CA_BUNDLE` or
`NODE_EXTRA_CA_CERTS` bundle as the API's other outbound clients. There is no
insecure-skip option.

The credential is write-only JSON:

```json
{ "username": "svc-orbit", "password": "…" }
```

Example API body:

```json
{
  "name": "ops-email",
  "kind": "smtp",
  "events": ["succeeded", "failed"],
  "smtpCredential": "{\"username\":\"svc-orbit\",\"password\":\"…\"}",
  "config": {
    "host": "mail.example.local",
    "port": 587,
    "security": "starttls",
    "from": "orbit@example.local",
    "to": ["ops@example.local"],
    "subject": "ORBIT run finished"
  }
}
```

`to`, `cc` and `bcc` accept an array or one address. The SMTP host is checked by the
outbound policy before connecting. The stored username and password are sent only to the
server they were entered for: an update that changes the host, port or security mode must
send `smtpCredential` again, or it is refused. Authentication is required; an anonymous IP relay is
not supported by this first slice.

### Telegram bot setup

1. Create a bot with [@BotFather](https://t.me/BotFather) and copy its token (only to ORBIT —
   never into chat, logs or a repository).
2. Add the bot to the target group or channel. For a channel, promote the bot to
   **administrator** with permission to post messages; otherwise Telegram rejects sends with
   a 400 and ORBIT shows the setup hint.
3. Find the numeric chat id (for example `-1001234567890`). `@channel` usernames are not
   accepted by `sendMessage`. A forum topic needs its numeric `message_thread_id`.
4. Create a Telegram notification, then use **Send test**. The test message is
   `ORBIT test notification — your output is configured correctly.` plus the note (if any);
   Telegram error descriptions are shown on the page, under "The test message did not arrive".

This feature is **output-only**: ORBIT does not receive Telegram messages, approve runs over
Telegram, or expose Telegram as an agent tool. No media, keyboards or inline buttons are sent.

### Create via API

Slack / Mattermost / generic webhook:

```bash
curl -X POST "$API/api/v1/outputs" \
  -H "Authorization: Bearer $ORBIT_TOKEN" \
  -H 'content-type: application/json' \
  -d '{
    "name": "release-slack",
    "kind": "slack",
    "agentIds": [],
    "events": ["succeeded", "failed"],
    "webhookUrl": "https://hooks.slack.com/services/...",
    "template": "@release-team please review"
  }'
```

- `kind`: `slack`, `mattermost`, `webhook`, `telegram`, `s3` or `smtp`
- `agentIds` (or `agentId` for one agent) or `teamId`: set one, not both (the API returns a
  validation error for both). With neither, the notification applies to every execution in the organization, and
  creating or changing it needs `settings:write` and the owner or admin role: in practice an
  Owner, because the built-in Admin lacks `settings:write`.
- On `PATCH`, what you leave out stays. To send for every agent, send `"agentIds": []`, and
  `"teamId": null` when it sends for a team now. `"agentId": null` alone does not remove the
  agents: every answer of the API contains it.
- `teamId` fires once when the team run finishes, not per child execution.
- `events`: `succeeded`, `failed`, `cancelled` (default: these three) and
  `approval_requested`
- `webhookUrl`: write-only for webhook kinds; encrypted at rest and never returned
- `botToken`: write-only for Telegram; encrypted at rest, never returned, logged or published
  in an event. On `PATCH`, omit it to keep the stored token; changing the kind requires a new
  credential for that kind.
- `smtpCredential`: write-only JSON `{username,password}` for SMTP; encrypted at rest. On
  `PATCH`, omit it to keep the stored one, except when the host, port or security changes.
- `chatId` / `messageThreadId`: numeric Telegram destination. Both are returned by the API;
  only `chatId` is required.
- `template`: an optional note added under the run summary (plain text, no placeholders)

For Slack/Mattermost use an **incoming webhook URL**. The body is `{"text": "..."}`.

The text is `<agent> <status> — <task>` (or `Agent team run <status> — <task>`), then up to
3,000 characters of the output or error, then the note after a blank line.

For `webhook`, ORBIT POSTs JSON with `event` (`execution.<status>`, `team_run.<status>`,
`approval.requested` or `test`), `deliveryId`, `text`, an `execution` object (`id`, `agentName`, `status`, `output`,
`error`) and, for a team run, a `teamRun` object (`id`, `teamId`, `status`, `output`,
`error`). For a waiting approval, an `approval` object has its `id`, `action` and `expiresAt`;
the arguments stay in ORBIT.

Telegram:

```bash
curl -X POST "$API/api/v1/outputs" \
  -H "Authorization: Bearer $ORBIT_TOKEN" \
  -H 'content-type: application/json' \
  -d '{
    "name": "release-telegram",
    "kind": "telegram",
    "events": ["succeeded", "failed"],
    "botToken": "123456:bot-token",
    "chatId": "-1001234567890",
    "messageThreadId": null,
    "template": "Release finished"
  }'
```

For `telegram`, ORBIT calls the official Bot API:

```http
POST https://api.telegram.org/bot<token>/sendMessage
Content-Type: application/json

{
  "chat_id": "-1001234567890",
  "text": "<rendered output>",
  "disable_web_page_preview": true,
  "message_thread_id": "42"
}
```

`message_thread_id` is omitted when no topic is configured. Text is split on line boundaries
into messages below Telegram's 4096-character limit, and every part carries a
`[ORBIT delivery <id> — part n/N]` footer when sent from the outbox. The delivery records how
many parts Telegram accepted; a retry after a failure on a later part resumes after that
counter instead of reposting the earlier parts. A crash between accepting a part and
recording the counter can still repeat that one part, so delivery remains at-least-once.

### Test

```bash
curl -X POST "$API/api/v1/outputs/$OUTPUT_ID/test" \
  -H "Authorization: Bearer $ORBIT_TOKEN"
```

The test sends `ORBIT test notification — your output is configured correctly.` (plus the
note, if any) and returns `502 output_delivery_failed` with the provider description when
delivery fails. Telegram 401/403 map to "bot token or chat access invalid"; chat-related 400s
include the group/channel administrator hint. Tokens are redacted from all error text.

Webhook URLs and the fully assembled Telegram URL (including the token path) are checked
against the outbound network policy before any request (loopback, link-local and
cloud-metadata targets are refused; see [Providers](providers.md#outbound-network-policy)).
The Telegram host is fixed to `api.telegram.org`. An operator may set
`ORBIT_TELEGRAM_API_BASE_URL` for a proxy, mock server or test harness; the override is
still guarded on every send and is never tenant-configurable.

### Delivery

Delivery is **at-least-once** and driven by a background outbox loop on every API replica.

- **Enqueue**: each notification keeps a high-water mark and only delivers runs that finished
  after it was created (or last re-enabled), so a new notification never back-fills history and an
  API outage of any length still delivers every finished run once. Deliveries are unique per
  `(output, execution)` / `(output, team run)`.
- **Claim**: rows are claimed atomically (`FOR UPDATE SKIP LOCKED`) with a 120 s lease, so
  replicas and overlapping ticks never send the same delivery concurrently. Up to eight are
  sent at the same time, and one at a time per notification, so a receiver that does not
  answer holds up its own deliveries only. A sender that
  crashes mid-send leaves the row `sending`; it is reclaimed after the lease expires and
  counts as an attempt.
- **Rendering**: the built-in run summary is used for every kind and the configured template
  note is appended to it. Telegram text is then split as described above.
- **Idempotency**: every delivery sends its id as `Idempotency-Key` and
  `X-Orbit-Delivery-Id` headers (and `deliveryId` in `webhook` bodies). Telegram parts use
  `<delivery-id>-<part>` as the idempotency key. Slack/Mattermost/Telegram ignore the headers;
  receivers should de-duplicate on the delivery id shown in the message footer. Telegram
  retries resume from the last accepted part (see above), so earlier parts are not reposted.
- **Failures**:

| Result | Action |
|---|---|
| 2xx | `succeeded` |
| 5xx, 408, 429, network error/timeout, a host name that does not resolve | retry with backoff (30 s x attempt); `dead` after 5 attempts |
| other 4xx / 3xx, missing credential, Telegram auth/chat error, S3 configuration or blocked endpoint | `failed` immediately, never retried. A 307 or 308 to the same host and port is followed; any other redirect would lose the message, so set the final address |
| notification disabled or deleted, run deleted | `skipped` (no request sent) |

- List notifications: `GET /api/v1/outputs`; update/delete via `PATCH/DELETE /api/v1/outputs/{id}`.

### Delivery history

The notification page lists **Recent deliveries**: Delivered, Refused (`failed`), Gave up
(`dead`), Retrying (with the next try), Queued, Sending or Skipped, with the run each one
reported on, the HTTP status and error, and the number of attempts. Test messages are sent
directly and are not listed. When the newest delivery of a notification that is on was refused
or gave up, the list shows the notification as **Failing** and its page says why.

```bash
curl "$API/api/v1/outputs/$OUTPUT_ID/deliveries?limit=50" \
  -H "Authorization: Bearer $ORBIT_TOKEN"
```

Newest first, over the newest 500 deliveries; `limit` is 1–500 (default 50) and `cursor`
is the previous page's `nextCursor`. Each item has `status`, `attempts`,
`responseStatus`, `error` (never the webhook URL or bot token), `nextAttemptAt` for a
pending delivery, and the run: `executionId` or `teamRunId`, `task` and `agentName`.
`GET /api/v1/outputs` adds `lastDelivery` (the same fields without the run) to each notification
that has one.

The run fields are left out unless the caller may see the run: a notification for one agent or
team shows them to anyone who can see that agent or team, an organization-wide notification only
to an owner or admin, because it reports on every agent's runs.

Notifications that name an agent or team need manage access to it; an organization-wide
notification is visible to everyone with `settings:read`.

Terminal delivery rows (`succeeded`, `failed`, `dead`, `skipped`) are pruned after 30 days
by the background reaper; pending and in-flight deliveries are never removed. Set
`ORBIT_OUTPUT_DELIVERY_RETENTION_DAYS` (Helm `platform.outputDeliveryRetentionDays`) to a
different number of days, or `0` to keep delivery history forever.

### Testing Telegram

No real bot token or chat id is needed for the automated mock-server suite; it covers
success, 401 auth failure, chat-not-found, long text splitting and the outbound guard.

### Optional live E2E

A live check is deliberately manual because it needs a real bot token and destination:

1. Create a private group, add the bot, and read its numeric chat id.
2. Create a Telegram notification with that token/chat id in a disposable ORBIT organisation.
3. Press **Send test** and confirm the group receives
   `ORBIT test notification — your output is configured correctly.`
4. Run a short agent execution subscribed to `succeeded` and confirm its rendered summary
   (plus template note) arrives. Optionally force a `failed` run and a very long output to
   verify the error description and message splitting.
5. Delete or disable the notification afterwards. Never commit the token or chat id to a workspace,
   fixture or issue.

Not yet implemented: HMAC signing for generic webhooks and placeholders in the note.
