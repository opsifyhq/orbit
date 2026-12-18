"""A disposable HTTPS sink that records delivery IDs independently of SQL."""

import json
import time

import lifecycle as lab
import trust

server = """
const fs=require('fs'), https=require('https'), http=require('http')
const hits=[]
https.createServer({key:fs.readFileSync('/tls/old.key'),cert:fs.readFileSync('/tls/old.crt')},(req,res)=>{
  if(req.method!=='POST'||req.url!=='/notify'){res.writeHead(404);res.end();return}
  hits.push(req.headers['idempotency-key'])
  req.resume()
  res.writeHead(204)
  res.end()
}).listen(8443,'0.0.0.0')
http.createServer((req,res)=>res.end(JSON.stringify(hits))).listen(8081,'127.0.0.1')
"""


def register(agent):
    image = json.loads(
        lab.run(lab.k + ["get", "deploy", lab.ns + "-web", "-o", "json"])
    )["spec"]["template"]["spec"]["containers"][0]["image"]
    trust.server = server
    trust.deploy_server(image)
    proc, api = lab.forward("api", 8080)
    try:
        lab.request(
            api + "/api/v1/outputs",
            {
                "name": "Synthetic",
                "agentId": agent,
                "kind": "webhook",
                "events": ["succeeded"],
                "enabled": True,
                "webhookUrl": "https://" + trust.host + ":8443/notify",
            },
        )
    finally:
        proc.terminate()
        proc.wait(timeout=10)


def verify(sql, count):
    for _ in range(45):
        rows = sql(
            "SELECT id FROM output_deliveries WHERE status='succeeded' AND attempts=1"
        ).splitlines()
        if len(rows) == count:
            hits = json.loads(
                lab.run(
                    lab.k
                    + [
                        "exec",
                        trust.host,
                        "--",
                        "node",
                        "-e",
                        "fetch('http://127.0.0.1:8081').then(r=>r.text()).then(console.log)",
                    ]
                )
            )
            lab.check(
                sorted(hits) == sorted(rows)
                and sql("SELECT count(*) FROM output_deliveries") == str(count),
                "unexpected webhook effects",
            )
            lab.report(f"verified {count} independent webhook delivery IDs")
            return
        time.sleep(1)
    raise RuntimeError("expected single-attempt deliveries")
