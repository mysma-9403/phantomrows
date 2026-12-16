-- MariaDB keeps engine-independent statistics in mysql.table_stats,
-- mysql.column_stats (histograms live here) and mysql.index_stats, on top of
-- the InnoDB persistent statistics.  All of it is injectable.
SELECT CONCAT('REPLACE INTO mysql.table_stats (db_name,table_name,cardinality) VALUES (',
              QUOTE(db_name), ',', QUOTE(table_name), ',', cardinality, ');')
FROM mysql.table_stats WHERE db_name = DATABASE();

SELECT CONCAT('REPLACE INTO mysql.column_stats ',
              '(db_name,table_name,column_name,min_value,max_value,nulls_ratio,avg_length,avg_frequency,hist_size,hist_type,histogram) VALUES (',
              QUOTE(db_name), ',', QUOTE(table_name), ',', QUOTE(column_name), ',',
              IFNULL(QUOTE(min_value),'NULL'), ',', IFNULL(QUOTE(max_value),'NULL'), ',',
              IFNULL(nulls_ratio,'NULL'), ',', IFNULL(avg_length,'NULL'), ',',
              IFNULL(avg_frequency,'NULL'), ',', IFNULL(hist_size,'NULL'), ',',
              IFNULL(QUOTE(hist_type),'NULL'), ',', IFNULL(QUOTE(histogram),'NULL'), ');')
FROM mysql.column_stats WHERE db_name = DATABASE();

SELECT CONCAT('REPLACE INTO mysql.index_stats (db_name,table_name,index_name,prefix_arity,avg_frequency) VALUES (',
              QUOTE(db_name), ',', QUOTE(table_name), ',', QUOTE(index_name), ',',
              prefix_arity, ',', IFNULL(avg_frequency,'NULL'), ');')
FROM mysql.index_stats WHERE db_name = DATABASE();
