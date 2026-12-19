- SMTP outputs connect to the addresses the outbound policy checked. Before, the
  host was checked and then looked up again when connecting, so a name that
  changed its answer in between (DNS rebinding) could reach an address the policy
  refuses. The certificate is still checked against the configured host name.
