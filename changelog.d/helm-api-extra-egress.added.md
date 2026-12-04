- The Helm chart emits an API egress NetworkPolicy and accepts
  `networkPolicy.api.extraEgress`, so a namespace default-deny can allow the connection
  test to reach an on-premises Exchange or Git server. DNS and the bundled database,
  NATS and launcher are always allowed; extra rules are additive.
