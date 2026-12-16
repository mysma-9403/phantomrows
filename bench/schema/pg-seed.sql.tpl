-- Deterministic dataset. __ORDERS__ and __CUSTOMERS__ are substituted by the
-- runner; __SECONDS__ keeps the time span at three years whatever the row
-- count, so the literals in queries/ stay valid at any scale.
-- Multiplying the series index by a large prime scrambles the distribution
-- without making it random, so prod and shadow see the same data every time.
INSERT INTO customers (email, country, created_at, lifetime_value)
SELECT 'user' || g || '@example.com',
       CASE WHEN (g::bigint * 2654435761) % 100 < 40 THEN 'US'
            WHEN (g::bigint * 2654435761) % 100 < 60 THEN 'DE'
            WHEN (g::bigint * 2654435761) % 100 < 75 THEN 'GB'
            WHEN (g::bigint * 2654435761) % 100 < 80 THEN 'PL'
            WHEN (g::bigint * 2654435761) % 100 < 88 THEN 'FR'
            WHEN (g::bigint * 2654435761) % 100 < 94 THEN 'ES'
            ELSE 'NL' END,
       TIMESTAMPTZ '2023-01-01' + (g * INTERVAL '__CUSTOMER_SECONDS__ seconds'),
       ((g::bigint * 104729) % 500000) / 100.0
FROM generate_series(1, __CUSTOMERS__) g;

INSERT INTO orders (customer_id, status, total_cents, created_at, shipped_at)
SELECT 1 + (g::bigint * 7919) % 200000,
       CASE WHEN (g::bigint * 2654435761) % 100 < 80 THEN 'shipped'
            WHEN (g::bigint * 2654435761) % 100 < 92 THEN 'delivered'
            WHEN (g::bigint * 2654435761) % 100 < 97 THEN 'pending'
            WHEN (g::bigint * 2654435761) % 100 < 99 THEN 'cancelled'
            ELSE 'refunded' END,
       100 + (g::bigint * 104729) % 500000,
       -- orders arrive in id order, as they do in a real system, which gives
       -- orders_created_at_idx a correlation near 1.  If injection loses the
       -- correlation the shadow will cost index scans completely differently.
       TIMESTAMPTZ '2024-01-01' + (g * INTERVAL '__SECONDS__ seconds'),
       CASE WHEN (g::bigint * 2654435761) % 100 < 92
            THEN TIMESTAMPTZ '2024-01-01' + (g * INTERVAL '__SECONDS__ seconds') + INTERVAL '2 days'
            ELSE NULL END
FROM generate_series(1, __ORDERS__) g;

ANALYZE;
