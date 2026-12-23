-- Reversión de `create_blocklists`: primero las entradas (hija) y después las
-- fuentes (padre). Sin `DROP INDEX` explícito: SQLite borra el índice junto con
-- su tabla.
DROP TABLE blocklist_entries;
DROP TABLE blocklist_sources;
