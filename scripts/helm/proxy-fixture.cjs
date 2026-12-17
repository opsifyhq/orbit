// Disposable, synthetic issuer and TLS edge for one namespace-scoped chart trial.
const fs = require("node:fs");
const http = require("node:http");
const https = require("node:https");
const crypto = require("node:crypto");
const { origin, issuer, backend, gate } = JSON.parse(
  fs.readFileSync("/tls/config"),
);
const { publicKey, privateKey } = crypto.generateKeyPairSync("rsa", {
  modulusLength: 2048,
});
const keys = [
  {
    ...publicKey.export({ format: "jwk" }),
    kid: "test",
    alg: "RS256",
    use: "sig",
  },
];
const encode = (value) =>
  Buffer.from(JSON.stringify(value)).toString("base64url");
const grants = new Map();
const callback = origin + "/auth/callback";
https
  .createServer(
    {
      key: fs.readFileSync("/tls/old.key"),
      cert: fs.readFileSync("/tls/old.crt"),
    },
    async (req, res) => {
      const url = new URL(req.url, origin);
      const json = (data) => {
        res.setHeader("Content-Type", "application/json");
        res.setHeader("Cache-Control", "no-store");
        res.end(JSON.stringify(data));
      };
      const refuse = () => {
        res.writeHead(403);
        res.end();
      };
      if (url.pathname === "/.well-known/openid-configuration")
        return json({
          issuer,
          authorization_endpoint: origin + "/authorize",
          token_endpoint: issuer + "/token",
          jwks_uri: issuer + "/keys",
        });
      if (url.pathname === "/keys") return json({ keys });
      if (url.pathname === "/token" && req.method === "POST") {
        let body = "";
        for await (const chunk of req) {
          body += chunk;
          if (body.length > 4096) return refuse();
        }
        const form = new URLSearchParams(body);
        const code = form.get("code");
        const grant = grants.get(code);
        grants.delete(code);
        if (
          !grant ||
          form.get("redirect_uri") !== callback ||
          form.get("client_id") !== "trial" ||
          crypto
            .createHash("sha256")
            .update(form.get("code_verifier") || "")
            .digest("base64url") !== grant
        )
          return refuse();
        const now = Math.floor(Date.now() / 1000);
        const claims = {
          iss: issuer,
          aud: "trial",
          sub: "operator",
          iat: now,
          exp: now + 300,
          email: "operator@example.test",
          email_verified: true,
          name: "Trial Operator",
        };
        const content =
          encode({ alg: "RS256", kid: "test", typ: "JWT" }) +
          "." +
          encode(claims);
        const token =
          content +
          "." +
          crypto
            .sign("sha256", Buffer.from(content), privateKey)
            .toString("base64url");
        return json({
          id_token: token,
          access_token: token,
          token_type: "Bearer",
          expires_in: 300,
        });
      }
      if (
        req.headers["x-trial"] !== gate ||
        req.headers.host !== new URL(origin).host
      )
        return refuse();
      if (url.pathname === "/authorize") {
        const q = url.searchParams;
        if (
          q.get("redirect_uri") !== callback ||
          q.get("client_id") !== "trial" ||
          q.get("code_challenge_method") !== "S256" ||
          !q.get("state") ||
          !q.get("code_challenge")
        )
          return refuse();
        const code = crypto.randomUUID();
        grants.set(code, q.get("code_challenge"));
        res.writeHead(302, {
          Location:
            callback +
            "?" +
            new URLSearchParams({ code, state: q.get("state") }),
        });
        return res.end();
      }
      if (/^\/(metrics|mcp|launcher|api\/v1\/worker)(\/|$)/.test(url.pathname))
        return refuse();
      const headers = { ...req.headers };
      for (const key of Object.keys(headers)) {
        if (
          key.startsWith("x-forwarded-") ||
          ["forwarded", "x-trial", "x-real-ip", "connection"].includes(key)
        )
          delete headers[key];
      }
      headers["x-forwarded-proto"] = "https";
      headers["x-forwarded-host"] = headers.host;
      const upstream = http.request(
        {
          hostname: backend,
          port: 80,
          path: url.pathname + url.search,
          method: req.method,
          headers,
        },
        (response) => {
          res.writeHead(response.statusCode, response.headers);
          response.pipe(res);
        },
      );
      upstream.on("error", () => {
        if (!res.headersSent) res.writeHead(502);
        res.end();
      });
      res.on("close", () => upstream.destroy());
      req.pipe(upstream);
    },
  )
  .listen(8443, "0.0.0.0");
