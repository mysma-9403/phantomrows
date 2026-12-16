CREATE TABLE customers (
    id             BIGINT       NOT NULL AUTO_INCREMENT PRIMARY KEY,
    email          VARCHAR(190) NOT NULL,
    country        CHAR(2)      NOT NULL,
    created_at     DATETIME     NOT NULL,
    lifetime_value DECIMAL(12,2) NOT NULL,
    UNIQUE KEY customers_email_key (email),
    KEY customers_country_idx (country)
) ENGINE=InnoDB;

CREATE TABLE orders (
    id          BIGINT      NOT NULL AUTO_INCREMENT PRIMARY KEY,
    customer_id BIGINT      NOT NULL,
    status      VARCHAR(16) NOT NULL,
    total_cents BIGINT      NOT NULL,
    created_at  DATETIME    NOT NULL,
    shipped_at  DATETIME    NULL,
    KEY orders_customer_id_idx (customer_id),
    KEY orders_created_at_idx (created_at),
    KEY orders_status_idx (status)
) ENGINE=InnoDB;
