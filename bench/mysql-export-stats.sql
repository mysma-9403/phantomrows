-- Export InnoDB persistent statistics as REPLACE statements.
-- Catalog reads only; no row of user data is touched.
-- Run with:  mysql -N -B -e "source mysql-export-stats.sql"
SELECT CONCAT('REPLACE INTO mysql.innodb_table_stats ',
              '(database_name,table_name,last_update,n_rows,clustered_index_size,sum_of_other_index_sizes) VALUES (',
              QUOTE(database_name), ',', QUOTE(table_name), ',NOW(),', n_rows, ',',
              clustered_index_size, ',', sum_of_other_index_sizes, ');')
FROM mysql.innodb_table_stats
WHERE database_name = DATABASE() AND table_name IN ('orders','customers');

SELECT CONCAT('REPLACE INTO mysql.innodb_index_stats ',
              '(database_name,table_name,index_name,last_update,stat_name,stat_value,sample_size,stat_description) VALUES (',
              QUOTE(database_name), ',', QUOTE(table_name), ',', QUOTE(index_name), ',NOW(),',
              QUOTE(stat_name), ',', stat_value, ',', IFNULL(sample_size,'NULL'), ',',
              QUOTE(stat_description), ');')
FROM mysql.innodb_index_stats
WHERE database_name = DATABASE() AND table_name IN ('orders','customers');
