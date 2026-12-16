-- Generates the inject script for a shadow database, reading only catalogs.
-- This is the exact SQL shape the Rust exporter emits; keeping it here as
-- plain SQL means the mechanism can be verified without the binary.
-- Run with:  psql -Atq -f pg-export-stats.sql
SELECT format(
    'SELECT pg_restore_relation_stats(''schemaname'', %L, ''relname'', %L, '
    '''relpages'', %s::integer, ''reltuples'', %s::real, '
    '''relallvisible'', %s::integer, ''version'', %s::integer);',
    n.nspname, c.relname, c.relpages, c.reltuples, c.relallvisible,
    current_setting('server_version_num'))
FROM pg_class c
JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = 'public'
  AND c.relkind IN ('r', 'i', 'm', 'p')
  AND c.relpages > 0
ORDER BY c.relname;

SELECT format(
    'SELECT pg_restore_attribute_stats(''schemaname'', %L, ''relname'', %L, '
    '''attname'', %L, ''inherited'', %L::boolean, ''null_frac'', %s::real, '
    '''avg_width'', %s::integer, ''n_distinct'', %s::real%s%s%s%s%s%s%s);',
    s.schemaname, s.tablename, s.attname, s.inherited,
    s.null_frac, s.avg_width, s.n_distinct,
    CASE WHEN s.most_common_vals IS NULL THEN ''
         ELSE format(', ''most_common_vals'', %L', s.most_common_vals::text) END,
    CASE WHEN s.most_common_freqs IS NULL THEN ''
         ELSE format(', ''most_common_freqs'', %L::real[]', s.most_common_freqs::text) END,
    CASE WHEN s.histogram_bounds IS NULL THEN ''
         ELSE format(', ''histogram_bounds'', %L', s.histogram_bounds::text) END,
    CASE WHEN s.correlation IS NULL THEN ''
         ELSE format(', ''correlation'', %s::real', s.correlation) END,
    CASE WHEN s.most_common_elems IS NULL THEN ''
         ELSE format(', ''most_common_elems'', %L', s.most_common_elems::text) END,
    CASE WHEN s.most_common_elem_freqs IS NULL THEN ''
         ELSE format(', ''most_common_elem_freqs'', %L::real[]', s.most_common_elem_freqs::text) END,
    CASE WHEN s.elem_count_histogram IS NULL THEN ''
         ELSE format(', ''elem_count_histogram'', %L::real[]', s.elem_count_histogram::text) END)
FROM pg_stats s
WHERE s.schemaname = 'public'
ORDER BY s.tablename, s.attname;
