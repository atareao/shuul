-- Reversión de `create_ip_lists` (F2c-t): elimina primero las entradas (hija)
-- y después las listas (padre). Sin `DROP INDEX` explícito: SQLite borra el
-- índice junto con su tabla.
DROP TABLE ip_list_entries;
DROP TABLE ip_lists;
