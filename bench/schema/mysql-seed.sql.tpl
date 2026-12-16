-- The same dataset as the PostgreSQL run, so the engines are measured on the
-- same workload. __CUSTOMERS__ and __CUSTOMER_SECONDS__ are substituted by
-- the runner.
CREATE TABLE seq (n INT PRIMARY KEY) ENGINE=InnoDB;
INSERT INTO seq (n)
WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 1000)
SELECT n FROM c;

INSERT INTO customers (id, email, country, created_at, lifetime_value)
SELECT g, CONCAT('user', g, '@example.com'),
       CASE WHEN (g * 2654435761) % 100 <  40 THEN 'US'
            WHEN (g * 2654435761) % 100 <  60 THEN 'DE'
            WHEN (g * 2654435761) % 100 <  75 THEN 'GB'
            WHEN (g * 2654435761) % 100 <  80 THEN 'PL'
            WHEN (g * 2654435761) % 100 <  88 THEN 'FR'
            WHEN (g * 2654435761) % 100 <  94 THEN 'ES'
            ELSE 'NL' END,
       '2023-01-01' + INTERVAL (g * __CUSTOMER_SECONDS__) SECOND,
       ((g * 104729) % 500000) / 100.0
FROM (SELECT (a.n - 1) * 1000 + b.n AS g FROM seq a, seq b WHERE a.n <= __CUSTOMER_BLOCKS__) s;
