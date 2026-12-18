"""Synthetic database sentinels. No external connector action is performed."""

import uuid

import lifecycle as lab


def seed(sql):
    approval, artifact, write = [str(uuid.uuid4()) for _ in range(3)]
    sql(f"""BEGIN;
      INSERT INTO approvals (id,org_id,execution_id,requested_action)
      SELECT '{approval}',org_id,id,'{{"fixture":true}}' FROM executions WHERE status='succeeded';
      INSERT INTO artifacts (id,org_id,execution_id,agent_id,name,kind,version,digest,size_bytes)
      SELECT '{artifact}',org_id,id,agent_id,'trial','report',1,encode(sha256('{{}}'::bytea),'hex'),2
      FROM executions WHERE status='succeeded';
      INSERT INTO artifact_contents VALUES ('{artifact}', '{{}}');
      INSERT INTO bound_write_receipts(execution_id,write_id,intent,confirmation,confirmed_at)
      SELECT id,'{write}','{{"trial":true}}','{{"confirmed":true}}',now()
      FROM executions WHERE status='succeeded';
      COMMIT;""")

    def verify():
        result = sql(f"""SELECT count(*) FROM approvals a
            JOIN artifacts t USING(execution_id,org_id)
            JOIN artifact_contents c ON c.artifact_id=t.id
            JOIN bound_write_receipts r USING(execution_id)
            WHERE a.id='{approval}' AND a.status='pending' AND a.requested_action='{{"fixture":true}}'
            AND t.id='{artifact}' AND c.content='{{}}' AND encode(sha256(convert_to(c.content,'UTF8')),'hex')=t.digest
            AND r.write_id='{write}' AND r.confirmation='{{"confirmed":true}}'
            AND (SELECT count(*) FROM bound_write_receipts)=1;""")
        lab.check(result in ("1", b"1"), "approval, artifact or receipt changed")
        lab.report(
            "pending approval, artifact bytes and single synthetic receipt verified"
        )

    verify()
    return verify
