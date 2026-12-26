-- One approval for a commit, a push and a change request (ADR 0034, #672).
--
-- A consumed approval authorized exactly one write. A combined approval authorizes
-- two that reach the code host: its push and its change request, each at most once.
-- An approval for a single operation still authorizes one write, because a receipt
-- must name the operation of the proposal it claims.
DROP INDEX github_write_receipts_approval;
CREATE UNIQUE INDEX github_write_receipts_approval
    ON github_write_receipts ((intent->>'approvalId'), (intent->>'capability'))
    WHERE intent ? 'approvalId';

DROP INDEX bound_write_receipts_approval;
CREATE UNIQUE INDEX bound_write_receipts_approval
    ON bound_write_receipts ((intent->>'approvalId'), (intent->>'capability'))
    WHERE intent ? 'approvalId';
