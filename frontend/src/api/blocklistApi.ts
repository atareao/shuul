import { BASE_URL } from "@/constants";
import type Response from "@/models/response";
import type {
  BlocklistSource,
  NewBlocklistSource,
  UpdateBlocklistSource,
  BlocklistEntriesPage,
} from "@/models/blocklist_source";

/**
 * Cliente API de las fuentes de blocklist.
 *
 * Sigue el patrón de `loadData` del resto del proyecto: JWT Bearer desde
 * `localStorage`, redirección a `/` en 401 y mensaje legible extraído del
 * cuerpo JSON en el resto de errores.
 */

/** Tipo del objeto devuelto por `fetch`, para no chocar con el modelo `Response`. */
type FetchResponse = Awaited<ReturnType<typeof fetch>>;

const token = (): string | null => localStorage.getItem("token");

const headers = (): HeadersInit => ({
  "Content-Type": "application/json",
  ...(token() ? { Authorization: `Bearer ${token()}` } : {}),
});

/**
 * Centraliza el manejo de respuestas no-OK.
 *
 * Devuelve `null` cuando la respuesta es correcta (el llamante parsea el
 * cuerpo) o un `Response<T>` con `status`/`message` cuando hay error. En 401
 * redirige a `/` (sesión expirada), igual que `loadData`.
 */
async function ensureOk<T>(res: FetchResponse): Promise<Response<T> | null> {
  if (res.status === 401) {
    window.location.href = "/";
    return { status: 401, message: "Session expired" };
  }

  if (!res.ok) {
    let msg = `Error HTTP: ${res.status}`;
    try {
      const errBody = (await res.json()) as { message?: string };
      if (errBody.message) msg = errBody.message;
    } catch {
      /* cuerpo no JSON: se conserva el mensaje por defecto */
    }
    return { status: res.status, message: msg };
  }

  return null;
}

/** Lista las fuentes de blocklist. */
export async function fetchSources(): Promise<Response<BlocklistSource[]>> {
  const res = await fetch(`${BASE_URL}/api/v1/blocklist-sources`, {
    method: "GET",
    headers: headers(),
  });
  const err = await ensureOk<BlocklistSource[]>(res);
  if (err) return err;
  return res.json() as Promise<Response<BlocklistSource[]>>;
}

/** Obtiene una fuente de blocklist por su id. */
export async function getSource(
  id: number,
): Promise<Response<BlocklistSource>> {
  const res = await fetch(`${BASE_URL}/api/v1/blocklist-sources/${id}`, {
    method: "GET",
    headers: headers(),
  });
  const err = await ensureOk<BlocklistSource>(res);
  if (err) return err;
  return res.json() as Promise<Response<BlocklistSource>>;
}

/** Crea una fuente de blocklist. */
export async function createSource(
  body: NewBlocklistSource,
): Promise<Response<BlocklistSource>> {
  const res = await fetch(`${BASE_URL}/api/v1/blocklist-sources`, {
    method: "POST",
    headers: headers(),
    body: JSON.stringify(body),
  });
  const err = await ensureOk<BlocklistSource>(res);
  if (err) return err;
  return res.json() as Promise<Response<BlocklistSource>>;
}

/** Edita una fuente de blocklist. */
export async function updateSource(
  id: number,
  body: UpdateBlocklistSource,
): Promise<Response<BlocklistSource>> {
  const res = await fetch(`${BASE_URL}/api/v1/blocklist-sources/${id}`, {
    method: "PUT",
    headers: headers(),
    body: JSON.stringify(body),
  });
  const err = await ensureOk<BlocklistSource>(res);
  if (err) return err;
  return res.json() as Promise<Response<BlocklistSource>>;
}

/** Borra una fuente de blocklist. */
export async function deleteSource(id: number): Promise<Response<null>> {
  const res = await fetch(`${BASE_URL}/api/v1/blocklist-sources/${id}`, {
    method: "DELETE",
    headers: headers(),
  });
  const err = await ensureOk<null>(res);
  if (err) return err;
  return { status: res.status, message: "Deleted" };
}

/** Refresca manualmente una fuente de blocklist. */
export async function refreshSource(
  id: number,
): Promise<Response<BlocklistSource>> {
  const res = await fetch(
    `${BASE_URL}/api/v1/blocklist-sources/${id}/refresh`,
    { method: "POST", headers: headers() },
  );
  const err = await ensureOk<BlocklistSource>(res);
  if (err) return err;
  return res.json() as Promise<Response<BlocklistSource>>;
}

/** Lista las entradas de una fuente de blocklist (paginadas). */
export async function listEntries(
  id: number,
  limit = 50,
  offset = 0,
): Promise<Response<BlocklistEntriesPage>> {
  const res = await fetch(
    `${BASE_URL}/api/v1/blocklist-sources/${id}/entries?limit=${limit}&offset=${offset}`,
    { method: "GET", headers: headers() },
  );
  const err = await ensureOk<BlocklistEntriesPage>(res);
  if (err) return err;
  return res.json() as Promise<Response<BlocklistEntriesPage>>;
}
