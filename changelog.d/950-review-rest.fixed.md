- Two API replicas that start on a fresh database at once no longer both seed the demo
  data (#950).
- "Remove demo data" is offered only to a role with all three permissions the platform
  asks for (#950).
- The worker commands warn when an `https` address on this machine is rewritten to
  `host.docker.internal`, where its certificate does not match (#950).
- The line "A … worker is online" no longer counts a worker whose worker setup is limited
  to other agents (#950).
