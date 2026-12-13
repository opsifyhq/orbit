// #708: the only other host on an internal Docker network with no route out. It records
// every DNS question and every connection a harness container attempts, and serves a
// scripted OpenAI-compatible model so the real harness can run end to end.
//
//   DNS (UDP 53): every question is logged and answered with this host's address, so
//     whatever name a process looks up, its next connection comes here and is logged too.
//   HTTP 8080:    /v1/chat/completions, streamed. The first turn asks for the TOOL tool
//                 (ls or find); the turn after a tool result answers with a marker.
//                 MODEL=off answers 503; MODEL=down does not listen at all.
//                 POST /policy answers as ORBIT's tool broker would for an allowed call.
//   TCP 80, 443:  any other connection, logged with the Host header or TLS server name.
//
// One JSON object per line on stdout. Plain Node, no dependencies.
"use strict";
const dgram = require("node:dgram");
const http = require("node:http");
const net = require("node:net");

const SELF = process.env.SELF_IP;
const MODEL = process.env.MODEL ?? "on";
const MODEL_ON = MODEL === "on";
const TOOL = process.env.TOOL ?? "ls";
const TOOL_ARGS = { ls: { path: "." }, find: { pattern: "*.txt" } }[TOOL];
const log = (event) => process.stdout.write(JSON.stringify({ at: new Date().toISOString(), ...event }) + "\n");

// ---- DNS
function questionName(msg, offset) {
  const labels = [];
  while (offset < msg.length && msg[offset] !== 0) {
    const len = msg[offset];
    labels.push(msg.subarray(offset + 1, offset + 1 + len).toString("latin1"));
    offset += len + 1;
  }
  return { name: labels.join("."), end: offset + 1 };
}
const dns = dgram.createSocket("udp4");
dns.on("message", (msg, peer) => {
  if (msg.length < 12) return;
  const { name, end } = questionName(msg, 12);
  const type = msg.readUInt16BE(end);
  log({ kind: "dns", from: peer.address, name, type: type === 1 ? "A" : type === 28 ? "AAAA" : type });
  const header = Buffer.from(msg.subarray(0, 12));
  header[2] = 0x81; // response, recursion desired
  header[3] = 0x80; // recursion available, no error
  const question = msg.subarray(12, end + 4);
  if (type !== 1) {
    header.writeUInt16BE(0, 6);
    dns.send(Buffer.concat([header, question]), peer.port, peer.address);
    return;
  }
  header.writeUInt16BE(1, 6); // one answer
  const answer = Buffer.alloc(16);
  answer.writeUInt16BE(0xc00c, 0);
  answer.writeUInt16BE(1, 2);
  answer.writeUInt16BE(1, 4);
  answer.writeUInt32BE(5, 6);
  answer.writeUInt16BE(4, 10);
  SELF.split(".").forEach((octet, i) => (answer[12 + i] = Number(octet)));
  dns.send(Buffer.concat([header, question, answer]), peer.port, peer.address);
});
dns.bind(53, "0.0.0.0");

// ---- other ports: record and close
function sniName(chunk) {
  // TLS ClientHello: find the server_name extension.
  try {
    if (chunk[0] !== 0x16) return undefined;
    let p = 43;
    p += 1 + chunk[p];
    p += 2 + chunk.readUInt16BE(p);
    p += 1 + chunk[p];
    const end = p + 2 + chunk.readUInt16BE(p);
    p += 2;
    while (p + 4 <= end) {
      const type = chunk.readUInt16BE(p);
      const len = chunk.readUInt16BE(p + 2);
      if (type === 0) return chunk.subarray(p + 9, p + 4 + len).toString("latin1");
      p += 4 + len;
    }
  } catch {}
  return undefined;
}
for (const port of [80, 443]) {
  net
    .createServer((socket) => {
      socket.once("data", (chunk) => {
        const text = chunk.toString("latin1");
        const host = port === 443 ? sniName(chunk) : /\r\nhost: ([^\r\n]+)/i.exec(text)?.[1];
        log({ kind: "connect", from: socket.remoteAddress, port, host, request: port === 80 ? text.split("\r\n")[0] : undefined });
        socket.destroy();
      });
      socket.on("error", () => {});
    })
    .listen(port, "0.0.0.0");
}

// ---- scripted model
const sse = (res, chunks) => {
  res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
  for (const chunk of chunks) res.write(`data: ${JSON.stringify(chunk)}\n\n`);
  res.end("data: [DONE]\n\n");
};
const delta = (model, d, finish = null) => ({
  id: "chatcmpl-scripted",
  object: "chat.completion.chunk",
  created: Math.floor(Date.now() / 1000),
  model,
  choices: [{ index: 0, delta: d, finish_reason: finish }],
});
const model = http
  .createServer((req, res) => {
    let body = "";
    req.on("data", (c) => (body += c));
    req.on("end", () => {
      let parsed = {};
      try {
        parsed = JSON.parse(body || "{}");
      } catch {}
      if (req.url === "/policy") {
        log({ kind: "policy", from: req.socket.remoteAddress, host: req.headers.host, tool: parsed.tool, authorization: req.headers.authorization ? "present" : "absent" });
        res.writeHead(200, { "content-type": "application/json" });
        res.end("{}");
        return;
      }
      const messages = parsed.messages ?? [];
      const toolMessage = messages.find((m) => m.role === "tool");
      const toolTurn = Boolean(toolMessage);
      const toolResult = toolMessage
        ? (typeof toolMessage.content === "string" ? toolMessage.content : JSON.stringify(toolMessage.content)).slice(0, 160)
        : undefined;
      log({
        kind: "model",
        from: req.socket.remoteAddress,
        method: req.method,
        path: req.url,
        host: req.headers.host,
        model: parsed.model,
        stream: parsed.stream === true,
        authorization: req.headers.authorization ? "present" : "absent",
        turn: toolTurn ? "after-tool" : "first",
        toolResult,
        answered: MODEL_ON,
      });
      if (!MODEL_ON) {
        res.writeHead(503, { "content-type": "application/json" });
        res.end(JSON.stringify({ error: { message: "scripted endpoint is off" } }));
        return;
      }
      if (req.method !== "POST" || !req.url.endsWith("/chat/completions")) {
        res.writeHead(404).end();
        return;
      }
      if (!req.headers.authorization) {
        res.writeHead(401, { "content-type": "application/json" });
        res.end(JSON.stringify({ error: { message: "missing credential" } }));
        return;
      }
      const model = parsed.model;
      if (!toolTurn) {
        sse(res, [
          delta(model, { role: "assistant", content: "Listing the workspace. " }),
          delta(model, {
            tool_calls: [{ index: 0, id: "call_1", type: "function", function: { name: TOOL, arguments: JSON.stringify(TOOL_ARGS) } }],
          }),
          delta(model, {}, "tool_calls"),
        ]);
      } else {
        sse(res, [
          delta(model, { role: "assistant", content: "PI_OFFLINE" }),
          delta(model, { content: "_OK" }),
          delta(model, {}, "stop"),
        ]);
      }
    });
  })
if (MODEL === "down") log({ kind: "ready", model: MODEL });
else model.listen(8080, "0.0.0.0", () => log({ kind: "ready", model: MODEL, tool: TOOL }));
