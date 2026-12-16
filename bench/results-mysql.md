| query | category | prod | shadow | M1 | prod rows | shadow rows | M2 |
|---|---|---|---|:--:|--:|--:|:--:|
| q01-pkey-lookup | pkey-lookup | `table=orders access=const key=PRIMARY` | `message=no matching row in const table` | FAIL | 1.0 | 0.0 | FAIL |
| q02-ref-equality | ref-equality | `table=orders access=ref key=orders_customer_id_idx` | `table=orders access=ref key=orders_customer_id_idx` | PASS | 25.0 | 25.0 | PASS |
| q03-low-selectivity-scan | low-selectivity-scan | `table=orders access=ref key=orders_status_idx using_index` | `table=orders access=ref key=orders_status_idx using_index` | PASS | 2964910.0 | 6342.0 | FAIL |
| q04-high-selectivity-index | high-selectivity-index | `table=orders access=ref key=orders_status_idx using_index` | `table=orders access=ref key=orders_status_idx using_index` | PASS | 99446.0 | 6342.0 | FAIL |
| q05-range-narrow | range-narrow | `table=orders access=range key=orders_created_at_idx` | `table=orders access=range key=orders_created_at_idx` | PASS | 66104.0 | 1.0 | FAIL |
| q06-range-wide | range-wide | `table=orders access=range key=orders_created_at_idx using_index` | `table=orders access=range key=orders_created_at_idx using_index` | PASS | 2964910.0 | 1.0 | FAIL |
| q07-join-order | join-order | `nested_loop;  table=c access=ref key=customers_country_idx using_index;  table=o access=ref key=orders_customer_id_idx using_index` | `nested_loop;  table=c access=ref key=customers_country_idx using_index;  table=o access=ref key=orders_customer_id_idx using_index` | PASS | 18760.0 | 31151.0 | PASS |
| q08-order-by-limit | order-by-limit | `ordering_operation;  table=orders access=index key=orders_created_at_idx` | `ordering_operation;  table=orders access=index key=orders_created_at_idx` | PASS | 5929820.0 | 5929820.0 | PASS |
| q09-group-by | group-by | `grouping_operation;  table=orders access=index key=orders_customer_id_idx using_index` | `grouping_operation;  table=orders access=index key=orders_customer_id_idx using_index` | PASS | 5929820.0 | 5929820.0 | PASS |
| q10-join-selective | join-selective | `nested_loop;  table=c access=const key=customers_email_key using_index;  table=o access=ref key=orders_customer_id_idx` | `message=no matching row in const table` | FAIL | 1.0 | 0.0 | FAIL |
| q11-no-index-scan | no-index-scan | `table=orders access=ALL` | `table=orders access=ALL` | PASS | 1976408.0 | 1976408.0 | PASS |
| q12-index-vs-scan | index-vs-scan | `table=orders access=ref key=orders_status_idx` | `table=orders access=ref key=orders_status_idx` | PASS | 2964910.0 | 6342.0 | FAIL |

**M1 plan shape match: 10/12**
