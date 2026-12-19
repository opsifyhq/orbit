- An API token's last use is recorded at most once a minute, as a worker token's
  already was, instead of with a database write on every request.
