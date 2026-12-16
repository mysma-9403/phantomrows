CREATE TABLE customers (
    id             bigserial PRIMARY KEY,
    email          text        NOT NULL,
    country        char(2)     NOT NULL,
    created_at     timestamptz NOT NULL,
    lifetime_value numeric(12,2) NOT NULL
);

CREATE TABLE orders (
    id          bigserial PRIMARY KEY,
    customer_id bigint      NOT NULL,
    status      text        NOT NULL,
    total_cents bigint      NOT NULL,
    created_at  timestamptz NOT NULL,
    shipped_at  timestamptz
);

CREATE UNIQUE INDEX customers_email_key ON customers (email);
CREATE INDEX customers_country_idx     ON customers (country);
CREATE INDEX orders_customer_id_idx    ON orders (customer_id);
CREATE INDEX orders_created_at_idx     ON orders (created_at);
CREATE INDEX orders_status_idx         ON orders (status);
