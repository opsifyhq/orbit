# GitHub version 1 records

The shapes ORBIT stored and exchanged for GitHub delivery before ADR 0020
(ADR 0019, #681 to #691). `tests/shared_delivery_contract.rs` reads them with
the current types and writes them back unchanged. A change that breaks one of
these files breaks stored runs and workers that are still running: add a new
version beside it instead.

The files are written by hand from the version 1 types. They are not captured
from a database, and all values are invented.
