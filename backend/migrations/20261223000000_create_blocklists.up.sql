-- Blocklists comunitarias: feeds de IPs maliciosas (issue #165).
--
-- `blocklist_sources` guarda la **configuración y el estado** de cada feed: la
-- URL de descarga, el formato (`plain_cidr` en la v1), el modo de decisión
-- (`enforce` bloquea, `log_only` sólo registra), si está habilitada, su cadencia
-- de refresco y las marcas de la última sincronización.
--
-- El `status` que expone la API NO se persiste: se deriva de `last_error` y
-- `last_success_at` (`failed` si hay error vigente, `healthy` si hubo un éxito,
-- `unknown` si nunca se sincronizó). Guardarlo sería un segundo origen de verdad
-- que podría desincronizarse de sus columnas.
--
-- `blocklist_entries` contiene una red por fila (`network` con notación CIDR
-- canonizada, p. ej. `192.168.1.100/32`). El `UNIQUE(source_id, network)` hace de
-- la deduplicación una garantía del esquema, no una convención de la aplicación,
-- y `ON DELETE CASCADE` se lleva las entradas al borrar su fuente.
--
-- La instantánea en memoria (`BlocklistStore`) se carga desde estas dos tablas;
-- el índice en `source_id` acelera esa carga y el borrado en cascada. No se
-- persiste `ip_int`: el matcheo del camino caliente ocurre contra las redes
-- compiladas en memoria, nunca contra la base de datos.
CREATE TABLE blocklist_sources (
    id                     INTEGER PRIMARY KEY AUTOINCREMENT,
    name                   TEXT    NOT NULL UNIQUE,
    url                    TEXT    NOT NULL,
    format                 TEXT    NOT NULL DEFAULT 'plain_cidr',
    mode                   TEXT    NOT NULL DEFAULT 'enforce'
                                   CHECK (mode IN ('enforce', 'log_only')),
    enabled                INTEGER NOT NULL DEFAULT 1,
    refresh_interval_secs  INTEGER NOT NULL DEFAULT 1800
                                   CHECK (refresh_interval_secs > 0),
    last_refresh_at        TEXT,
    last_success_at        TEXT,
    last_error             TEXT,
    entry_count            INTEGER NOT NULL DEFAULT 0,
    etag                   TEXT,
    created_at             TEXT    NOT NULL,
    updated_at             TEXT    NOT NULL
);

CREATE TABLE blocklist_entries (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id INTEGER NOT NULL REFERENCES blocklist_sources(id) ON DELETE CASCADE,
    network   TEXT    NOT NULL,
    UNIQUE (source_id, network)
);

CREATE INDEX idx_blocklist_entries_source_id ON blocklist_entries(source_id);
