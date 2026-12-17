async () => {
  const headers = {
    authorization: "Bearer " + localStorage.getItem("orbit.access_token"),
    "content-type": "application/json",
  };
  const request = async (path, body) => {
    const response = await fetch("/api/v1/" + path, {
      headers,
      method: body ? "POST" : "GET",
      body: JSON.stringify(body),
    });
    if (!response.ok)
      throw Error(path.split("/")[0] + " HTTP " + response.status);
    return response.json();
  };
  await request("me");
  for (const path of ["/metrics", "/launcher", "/api/v1/worker/claim", "/mcp"])
    if ((await fetch(path)).status !== 403) return false;
  const agent = await request("agents", {
    apiVersion: "orbit.io/v1",
    kind: "Agent",
    metadata: { name: "trial-" + crypto.randomUUID() },
    spec: {
      model: { management: "harness" },
      instructions: { system: "Observe." },
      connectors: [],
      triggers: [],
      autonomy: { level: 1 },
      resources: { timeoutSeconds: 60, maxConcurrentExecutions: 1 },
    },
  });
  await request("agents/" + agent.id + "/activate", {});
  const execution = await request("agents/" + agent.id + "/executions", {
    task: "Probe",
    harness: "mock",
  });
  for (let attempt = 0; attempt < 2; attempt++) {
    const cancel = new AbortController();
    const timer = setTimeout(() => cancel.abort(), 10000);
    try {
      const response = await fetch(
        "/api/v1/executions/" + execution.id + "/events/stream",
        { headers, signal: cancel.signal },
      );
      if (
        !response.ok ||
        !response.headers.get("content-type").includes("text/event-stream")
      )
        return false;
      const reader = response.body.getReader();
      let text = "";
      while (!text.includes("\n\n")) {
        const { value, done } = await reader.read();
        if (done) return false;
        text += new TextDecoder().decode(value);
      }
      if (!text.includes("event: snapshot") || !text.includes(execution.id))
        return false;
    } finally {
      cancel.abort();
      clearTimeout(timer);
    }
  }
  return true;
};
