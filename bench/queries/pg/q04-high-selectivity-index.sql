-- A case-insensitive comparison looks harmless and cannot use
-- orders_status_idx, because the index is on status and not on lower(status).
SELECT count(*) FROM orders WHERE lower(status) = 'refunded';
