# Security

## What this tool moves between machines

`phantomrows export` reads database catalogs and writes a JSON document.
That document is not rows, but it is not free of your data either:

- A PostgreSQL histogram holds up to 100 real boundary values per column, and
  `most_common_vals` holds the most frequent values verbatim.
- A MySQL histogram holds string buckets base64-encoded. That is an encoding,
  not a redaction: `base64:type254:c2hpcHBlZA==` is the literal `shipped`.
- MariaDB's `mysql.column_stats` holds real `min_value` and `max_value`.

`--redact safe` is the default and drops concrete values for text, binary,
JSON, UUID, network and unrecognised types, keeping them only for numeric,
temporal and boolean columns. `--redact strict` drops them for every type.
`--redact raw` keeps everything and prints a warning. Every export lists the
columns it redacted, in the `redaction` section of the document.

Treat a statistics document as you would a schema dump plus aggregate
analytics: safe to put in CI, worth thinking about before putting in a public
repository.

## What privileges the collector needs

On PostgreSQL the tool issues catalog queries only and never a `SELECT`
against a user table, which is verifiable in a server log. It still needs a
role that *could* read the data: `pg_stats` is filtered by
`has_column_privilege` and `pg_read_all_stats` returns nothing. Use a
dedicated read-only role on a replica. `--relations-only` exports just
relation sizes and needs no table privileges at all.

Restoring statistics needs `MAINTAIN` on each table or database ownership, so
the shadow credentials are more privileged than the production ones. Keep them
separate.

## Reporting a vulnerability

Open a [private security advisory](../../security/advisories/new). Please do
not open a public issue for anything exploitable.

Things that are in scope and worth reporting:

- A statistics value that can escape its SQL literal during injection. The
  values are interpolated into `pg_restore_attribute_stats()` calls because
  the function is `VARIADIC "any"` and cannot take bound parameters, so the
  quoting in `phantomrows-pg::lit` and `phantomrows-mysql::lit` is
  security-relevant and has tests to match.
- A column type that `--redact safe` treats as a measurement when its values
  can identify a person.
- Anything that makes the tool read table data rather than catalogs.
