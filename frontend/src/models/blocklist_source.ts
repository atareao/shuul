/** Modo de una fuente de blocklist. */
export type BlocklistMode = "enforce" | "log_only";

/** Estado derivado de una fuente de blocklist. */
export type BlocklistStatus = "unknown" | "healthy" | "failed";

/**
 * Una fuente de blocklist, tal cual se sirve el backend.
 * El `status` se deriva del backend (no se persista).
 */
export interface BlocklistSource {
  id: number;
  name: string;
  url: string;
  format: string;
  mode: BlocklistMode;
  enabled: boolean;
  refresh_interval_secs: number;
  last_refresh_at: string | null;
  last_success_at: string | null;
  last_error: string | null;
  entry_count: number;
  etag: string | null;
  created_at: string;
  updated_at: string;
  status: BlocklistStatus;
}

/** Cuerpo para crear una fuente de blocklist. */
export interface NewBlocklistSource {
  name: string;
  url: string;
  format?: string;
  mode?: BlocklistMode;
  enabled?: boolean;
  refresh_interval_secs?: number;
}

/** Cuerpo para editar una fuente de blocklist (todos opcionales). */
export interface UpdateBlocklistSource {
  name?: string;
  url?: string;
  format?: string;
  mode?: BlocklistMode;
  enabled?: boolean;
  refresh_interval_secs?: number;
}

/** Paginada respuesta de entradas de una fuente. */
export interface BlocklistEntriesPage {
  entries: string[];
  total: number;
  limit: number;
  offset: number;
}

/** Méric de blocklist del endpoint `stats/blocklist`. */
export interface BlocklistStats {
  hits_enforce_total: number;
  hits_log_only_total: number;
  top_sources: Array<{ id: number; name: string; count: number }>;
}