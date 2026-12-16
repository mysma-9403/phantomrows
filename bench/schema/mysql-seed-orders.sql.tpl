-- One million orders per invocation, offset by __OFF__. __SECONDS__ keeps
-- the three-year span whatever the total row count.
INSERT INTO orders (id, customer_id, status, total_cents, created_at, shipped_at)
SELECT g, 1 + (g * 7919) % 200000,
       CASE WHEN (g * 2654435761) % 100 <  80 THEN 'shipped'
            WHEN (g * 2654435761) % 100 <  92 THEN 'delivered'
            WHEN (g * 2654435761) % 100 <  97 THEN 'pending'
            WHEN (g * 2654435761) % 100 <  99 THEN 'cancelled'
            ELSE 'refunded' END,
       100 + (g * 104729) % 500000,
       '2024-01-01' + INTERVAL (g * __SECONDS__) SECOND,
       CASE WHEN (g * 2654435761) % 100 < 92
            THEN '2024-01-01' + INTERVAL (g * __SECONDS__ + 172800) SECOND ELSE NULL END
FROM (SELECT __OFF__ + (a.n - 1) * 1000 + b.n AS g FROM seq a, seq b) s;
