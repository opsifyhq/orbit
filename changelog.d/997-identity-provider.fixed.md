- A slow identity provider no longer holds up signed-in people. When the cached signing keys
  were older than ten minutes, all their requests waited for the provider, for up to ten
  seconds in every thirty (#997).
