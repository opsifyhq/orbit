- **Review change** on a run opens the approval it is about. It opened the top of the list. When
  the request is no longer in the list, the page says so (#997).
- **Approve** and **Reject** show only on requests you may decide. Somebody who may only look at
  the agent, or who started the run while the organization asks for a different approver, reads
  who can. The request stays in the list. The API answers with `canDecide` and
  `needsOtherApprover` (#997).
