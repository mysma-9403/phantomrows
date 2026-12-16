| query | category | prod | shadow (hook on) | M1 shape | M2 rows | shadow (hook off) |
|---|---|---|---|:--:|:--:|---|
| q01-pkey-lookup | pkey-lookup | `Index Scan relation=orders index=orders_pkey scan=Forward` | `Index Scan relation=orders index=orders_pkey scan=Forward` | PASS | PASS | `Seq Scan relation=orders` |
| q02-ref-equality | ref-equality | `Bitmap Heap Scan relation=orders` | `Bitmap Heap Scan relation=orders` | PASS | PASS | `Seq Scan relation=orders` |
| q03-low-selectivity-scan | low-selectivity-scan | `Aggregate strategy=Plain partial=Finalize` | `Aggregate strategy=Plain partial=Finalize` | PASS | PASS | `Aggregate strategy=Plain` |
| q04-high-selectivity-index | high-selectivity-index | `Aggregate strategy=Plain` | `Aggregate strategy=Plain` | PASS | PASS | `Aggregate strategy=Plain` |
| q05-range-narrow | range-narrow | `Index Scan relation=orders index=orders_created_at_idx scan=Forward` | `Index Scan relation=orders index=orders_created_at_idx scan=Forward` | PASS | PASS | `Seq Scan relation=orders` |
| q06-range-wide | range-wide | `Aggregate strategy=Plain partial=Finalize` | `Aggregate strategy=Plain partial=Finalize` | PASS | PASS | `Aggregate strategy=Plain` |
| q07-join-order | join-order | `Aggregate strategy=Plain partial=Finalize` | `Aggregate strategy=Plain partial=Finalize` | PASS | PASS | `Aggregate strategy=Plain` |
| q08-order-by-limit | order-by-limit | `Limit` | `Limit` | PASS | PASS | `Limit` |
| q09-group-by | group-by | `Aggregate strategy=Sorted` | `Aggregate strategy=Sorted` | PASS | PASS | `Aggregate strategy=Hashed` |
| q10-join-selective | join-selective | `Nested Loop join=Inner` | `Nested Loop join=Inner` | PASS | PASS | `Nested Loop join=Inner` |
| q11-no-index-scan | no-index-scan | `Aggregate strategy=Plain partial=Finalize` | `Aggregate strategy=Plain partial=Finalize` | PASS | PASS | `Aggregate strategy=Plain` |
| q12-index-vs-scan | index-vs-scan | `Aggregate strategy=Plain partial=Finalize` | `Aggregate strategy=Plain partial=Finalize` | PASS | PASS | `Aggregate strategy=Plain` |

**M1 plan shape match: 12/12**
