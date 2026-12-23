-- Listas de IPs reutilizables para el operador `@ipMatchF` (F2c-t).
--
-- `ip_lists` guarda la identidad de la lista (nombre único no vacío y
-- descripción). El nombre es la referencia canónica que persisten las
-- condiciones (`rule_conditions.pattern`), de modo que renombrar una lista
-- exige la actualización en cascada de esas filas en la misma transacción.
--
-- `ip_list_entries` contiene una red por fila (`network` con notación CIDR
-- canonizada, p. ej. `192.168.1.100/32`). `ON DELETE CASCADE` hace que borrar
-- una lista se lleve sus entradas; la API impide borrar una lista referenciada
-- por alguna regla `@ipMatchF` (409).
--
-- El índice en `ip_list_id` acelera la carga de la instantánea en memoria
-- (`IpListStore`) y la resolución del borrado en cascada.
CREATE TABLE ip_lists (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT    NOT NULL UNIQUE,
    description TEXT    NOT NULL DEFAULT '',
    created_at  TEXT    NOT NULL,
    updated_at  TEXT    NOT NULL
);

CREATE TABLE ip_list_entries (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    ip_list_id INTEGER NOT NULL REFERENCES ip_lists(id) ON DELETE CASCADE,
    network    TEXT    NOT NULL
);

CREATE INDEX idx_ip_list_entries_ip_list_id ON ip_list_entries(ip_list_id);

-- Trigger: evita borrar una lista si hay reglas @ipMatchF que la referencian.
-- La API ya devuelve 409, pero este trigger protege también contra DELETE
-- directo en la BD (consola, scripts, rollback de versión antigua).
CREATE TRIGGER ip_lists_referenced_by_ipmatchf
BEFORE DELETE ON ip_lists
BEGIN
    SELECT RAISE(ABORT, 'ip list referenced by @ipMatchF rule')
    WHERE EXISTS (
        SELECT 1 FROM rule_conditions
        WHERE operator = '@ipMatchF' AND pattern = OLD.name
    );
END;
