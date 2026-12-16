| query | category | prod | shadow | M1 | prod rows | shadow rows | M2 |
|---|---|---|---|:--:|--:|--:|:--:|
| q01-pkey-lookup | pkey-lookup | `nested_loop;  table=orders access=const key=PRIMARY` | `table=None access=None;  message=Impossible WHERE noticed after reading const tables` | FAIL | 1.0 | 0.0 | FAIL |
| q02-ref-equality | ref-equality | `nested_loop;  table=orders access=ref key=orders_customer_id_idx` | `nested_loop;  table=orders access=ref key=orders_customer_id_idx` | PASS | 25.0 | 1.0 | FAIL |
| q03-low-selectivity-scan | low-selectivity-scan | `nested_loop;  table=orders access=ref key=orders_status_idx using_index` | `nested_loop;  table=orders access=ref key=orders_status_idx using_index` | PASS | 5000000.0 | 1.0 | FAIL |
| q04-high-selectivity-index | high-selectivity-index | `nested_loop;  table=orders access=ref key=orders_status_idx using_index` | `nested_loop;  table=orders access=ref key=orders_status_idx using_index` | PASS | 101756.0 | 1.0 | FAIL |
| q05-range-narrow | range-narrow | `nested_loop;  table=orders access=range key=orders_created_at_idx` | `nested_loop;  table=orders access=range key=orders_created_at_idx` | PASS | 70050.0 | 1.0 | FAIL |
| q06-range-wide | range-wide | `nested_loop;  table=orders access=index key=orders_created_at_idx using_index` | `nested_loop;  table=orders access=range key=orders_created_at_idx using_index` | FAIL | 5000000.0 | 1.0 | FAIL |
| q07-join-order | join-order | `nested_loop;  table=c access=ref key=customers_country_idx using_index;  table=o access=ref key=orders_customer_id_idx using_index` | `nested_loop;  table=c access=ref key=customers_country_idx using_index;  table=o access=ref key=orders_customer_id_idx using_index` | PASS | 19778.0 | 1.0 | FAIL |
| q08-order-by-limit | order-by-limit | `nested_loop;  table=orders access=index key=orders_created_at_idx` | `nested_loop;  table=orders access=index key=orders_created_at_idx` | PASS | 20.0 | 20.0 | PASS |
| q09-group-by | group-by | `nested_loop;  table=orders access=index key=orders_customer_id_idx using_index` | `nested_loop;  table=orders access=index key=orders_customer_id_idx using_index` | PASS | 5000000.0 | 5000000.0 | PASS |
| q10-join-selective | join-selective | `nested_loop;  table=c access=const key=customers_email_key using_index;  table=o access=ref key=orders_customer_id_idx` | `table=None access=None;  message=Impossible WHERE noticed after reading const tables` | FAIL | 1.0 | 0.0 | FAIL |
| q11-no-index-scan | no-index-scan | `nested_loop;  table=orders access=ALL` | `nested_loop;  table=orders access=ALL` | PASS | 5000000.0 | 5000000.0 | PASS |
| q12-index-vs-scan | index-vs-scan | `nested_loop;  table=orders access=ALL` | `nested_loop;  table=orders access=ref key=orders_status_idx` | FAIL | 5000000.0 | 1.0 | FAIL |

**M1 plan shape match: 8/12**
