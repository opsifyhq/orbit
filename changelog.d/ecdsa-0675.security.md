- `ecdsa` is updated to 0.17.1 (RUSTSEC-2026-0675: P-521 prehash signing reused its
  nonce). ORBIT reaches the crate through `jsonwebtoken`, and nothing in its code
  names P-521 or ES512. The update is in `Cargo.lock` only.
