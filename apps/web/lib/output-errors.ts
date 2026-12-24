/**
 * What a refused notification means, in words for the person filling in the form
 * (#950 U5). The API answers with a short technical reason; nothing here shows a setting
 * name or a permission code. No runtime imports, so `node --test` can load it.
 */

/** A name only the person who runs the installation would recognise. */
const INTERNAL_NAME = /\bORBIT_[A-Z0-9_]+\b|\b[a-z_]+:[a-z_]+\b(?=\s*$)/;

export interface OutputProblem {
  message: string;
  /** What to check or who to ask, when there is something to do. */
  check?: string;
  /** The installation does not allow the address: the handbook says how it is changed. */
  refused?: boolean;
}

export const ADDRESS_REFUSED =
  "This address is not allowed from this installation. The person who runs this ORBIT installation can allow it.";

function addressProblem(raw: string): OutputProblem | null {
  if (/not listed|not_listed|not permitted|is not allowed to connect|\(blocked\)/i.test(raw)) return { message: ADDRESS_REFUSED, refused: true };
  if (/invalid or not http|\(invalid\)/i.test(raw)) {
    return { message: "This is not a web address ORBIT can use. It must start with https:// or http://." };
  }
  if (/could not be resolved|\(dns\)/i.test(raw)) {
    return { message: "The host name in this address could not be found.", check: "Check the spelling of the address." };
  }
  return null;
}

/** The form field a server issue is about, from its `path`. */
export type OutputField = "webhookUrl" | "botToken" | "chatId" | "messageThreadId" | "smtp" | "s3" | "name" | null;

export function outputFieldOfPath(path: string): OutputField {
  if (/^webhookUrl/.test(path)) return "webhookUrl";
  if (/^botToken/.test(path)) return "botToken";
  if (/^chatId/.test(path)) return "chatId";
  if (/^messageThreadId/.test(path)) return "messageThreadId";
  if (/^smtpCredential/.test(path)) return "smtp";
  if (/^s3Credential/.test(path)) return "s3";
  if (/^name/.test(path)) return "name";
  return null;
}

/** A save the API refused, worded for the field it is about. */
export function explainOutputIssue(path: string, message: string): OutputProblem {
  const raw = message.trim();
  const field = outputFieldOfPath(path);
  if (field === "webhookUrl") {
    const address = addressProblem(raw);
    if (address) return address;
    if (/is required/i.test(raw)) return { message: "Enter the webhook URL." };
  }
  if (field === "botToken") {
    if (/is required/i.test(raw)) return { message: "Enter the bot token." };
    if (/must be a Telegram bot token/i.test(raw)) {
      return { message: "The bot token must look like <numeric id>:<secret>." };
    }
  }
  if (field === "smtp" && /is required/i.test(raw)) {
    return { message: "Enter the SMTP username and password again. They are needed when the server changes." };
  }
  const address = addressProblem(raw);
  if (address) return address;
  return { message: INTERNAL_NAME.test(raw) ? "ORBIT did not accept this value." : raw };
}

/** Why "Send test" did not arrive, and what to check. */
export function explainSendTestError(message?: string | null): OutputProblem {
  const raw = (message ?? "").trim();
  if (!raw) return { message: "The test message did not arrive, and the destination gave no reason." };
  const address = addressProblem(raw);
  if (address) return address;
  const status = /HTTP (\d{3})/.exec(raw)?.[1];
  if (status === "401" || status === "403") {
    return {
      message: `The destination refused the message (HTTP ${status}).`,
      check: "Check that the address or token is complete and still valid.",
    };
  }
  if (status === "404" || status === "410") {
    return {
      message: `Nothing receives messages at this address (HTTP ${status}).`,
      check: "The webhook may have been removed. Create a new one and save its address here.",
    };
  }
  if (status === "429") {
    return { message: "The destination is receiving too many messages (HTTP 429).", check: "Wait a minute and send the test again." };
  }
  if (status) {
    return {
      message: `The destination answered with an error (HTTP ${status}).`,
      check: status.startsWith("5") ? "The problem is on its side. Try again later." : "Check the address and what the destination expects.",
    };
  }
  if (/timeout|timed out/i.test(raw)) {
    return { message: "The destination did not answer in time.", check: "Check that it is running and can be reached from ORBIT." };
  }
  if (/certificate|\(tls\)/i.test(raw)) {
    return { message: "The destination's security certificate was not accepted.", check: "Check the certificate, or the https:// in the address." };
  }
  if (/\(connect\)|connection refused/i.test(raw)) {
    return { message: "Nothing accepted the connection.", check: "Check the host and port in the address." };
  }
  if (/error sending request/i.test(raw)) {
    return { message: "ORBIT could not reach the destination.", check: "Check the address, and that it can be reached from ORBIT." };
  }
  if (/redirect/i.test(raw)) {
    return { message: "The address sends ORBIT on to another host, which is not followed.", check: "Use the final address." };
  }
  if (/credential is missing/i.test(raw)) {
    return { message: "This notification has no stored address or token.", check: "Edit it and enter one." };
  }
  if (/SMTP host refused/i.test(raw)) {
    return { message: "The mail server refused the connection.", check: "Check the host, port and security setting." };
  }
  return { message: INTERNAL_NAME.test(raw) ? "The test message could not be sent." : raw };
}
