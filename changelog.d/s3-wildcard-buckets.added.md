- S3 connections accept `allowedBuckets: ["*"]` to allow every bucket the credential can
  reach. Matching stays exact otherwise (`orbit-*` is not a pattern); an empty list still
  denies every operation, and `buckets.list` shows only permitted buckets.
