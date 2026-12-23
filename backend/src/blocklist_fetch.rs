//! # Descarga, parseo y refresco de feeds de blocklist
//!
//! El ciclo de sincronización de un feed, en tres piezas que se pueden probar por
//! separado:
//!
//! - [`fetch_source`] descarga el texto del feed por HTTP(S) con timeout.
//! - [`parse_feed_lines`] lo convierte en redes CIDR **canonizadas**, ignorando
//!   comentarios y líneas vacías y descartando con un `warn!` lo que no parsea.
//! - [`refresh_source`] orquesta el ciclo completo: descarga, parseo, escritura
//!   *bulk*, marcas de estado e instantánea en memoria.
//!
//! ## Formato del feed (v1: `plain_cidr`)
//!
//! Texto plano, una entrada por línea: IPv4/IPv6 o CIDR. Las líneas vacías y las
//! que empiezan por `#` o `;` se ignoran. Cubre FireHOL/Spamhaus DROP y cualquier
//! lista exportada como texto.
//!
//! ## Degradación segura
//!
//! Un refresco que falla **no** toca las entradas persistidas ni la instantánea
//! en memoria: se marca `status=failed` con `last_error` y el WAF sigue operando
//! con la última data buena. Un feed que responde `200` pero no trae ninguna
//! entrada válida también cuenta como fallo —vaciar la lista por un feed roto
//! sería peor que conservarla—.
//!
//! ## Configuración (variables de entorno)
//!
//! | Variable | Por defecto | Qué es |
//! |---|---|---|
//! | `BLOCKLIST_REFRESH_ENABLED` | `true` | Interruptor global del scheduler |
//! | `BLOCKLIST_REFRESH_TICK_SECS` | `60` | Tick del scheduler |
//! | `BLOCKLIST_HTTP_TIMEOUT_SECS` | `15` | Timeout de descarga de un feed |
//! | `BLOCKLIST_MAX_ENTRIES_PER_SOURCE` | `200000` | Tope de entradas por fuente |

use crate::models::AppState;
use crate::models::blocklist_entry::bulk_replace;
use crate::models::blocklist_source::BlocklistSource;
use crate::models::error::AppError;
use chrono::Utc;
use std::collections::HashSet;
use std::str::FromStr;
use std::time::Duration;
use tracing::{debug, info, warn};

/// Interruptor global del scheduler, por defecto activo.
pub const DEFAULT_REFRESH_ENABLED: bool = true;
/// Tick del scheduler, en segundos.
pub const DEFAULT_TICK_SECS: u64 = 60;
/// Timeout de descarga de un feed, en segundos.
pub const DEFAULT_HTTP_TIMEOUT_SECS: u64 = 15;
/// Tope de entradas aceptadas por fuente: el límite de seguridad frente a un feed
/// enorme o malicioso.
pub const DEFAULT_MAX_ENTRIES_PER_SOURCE: usize = 200_000;
/// Tope de bytes aceptados del cuerpo de un feed (64 MiB).
pub const MAX_FEED_BYTES: usize = 64 * 1024 * 1024;

/// Variable que permite feeds de IP privadas (útil para tests con wiremock).
/// Por defecto `false` (segura en producción). En tests, se puede ponerla a
/// `true` para que wiremock (que corre en `127.0.0.1`) no rechace.
const ENV_ALLOW_PRIVATE_FEEDS: &str = "BLOCKLIST_ALLOW_PRIVATE_FEEDS";

/// Lee si se permiten feeds de IP privadas (útil para tests con wiremock).
fn allow_private_feeds() -> bool {
    std::env::var(ENV_ALLOW_PRIVATE_FEEDS)
        .is_ok_and(|v| v.trim().to_lowercase() == "true" || v.trim() == "1")
}

/// Configuración del subsistema de blocklists.
#[derive(Debug, Clone, Copy)]
pub struct BlocklistConfig {
    /// Si es `false`, el scheduler no arranca (el refresco manual sigue vivo).
    pub refresh_enabled: bool,
    /// Tick del scheduler, en segundos.
    pub tick_secs: u64,
    /// Timeout de descarga de un feed, en segundos.
    pub http_timeout_secs: u64,
    /// Tope de entradas aceptadas por fuente.
    pub max_entries_per_source: usize,
}

impl Default for BlocklistConfig {
    fn default() -> Self {
        Self {
            refresh_enabled: DEFAULT_REFRESH_ENABLED,
            tick_secs: DEFAULT_TICK_SECS,
            http_timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
            max_entries_per_source: DEFAULT_MAX_ENTRIES_PER_SOURCE,
        }
    }
}

/// Lee una variable de entorno numérica; si falta o no parsea, avisa y devuelve
/// el valor por defecto.
fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    let raw = std::env::var(name);
    match raw {
        Ok(value) => value.trim().parse::<T>().unwrap_or_else(|_| {
            warn!("{name} no es un valor válido («{value}»): se usa el valor por defecto");
            default
        }),
        Err(_) => default,
    }
}

/// Lee una variable de entorno booleana (`true`/`false`, `1`/`0`).
fn env_bool_or(name: &str, default: bool) -> bool {
    std::env::var(name).map_or(default, |value| {
        match value.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => true,
            "false" | "0" | "no" | "off" => false,
            _ => {
                warn!("{name} no es un booleano válido («{value}»): se usa el valor por defecto");
                default
            },
        }
    })
}

impl BlocklistConfig {
    /// Lee la configuración del entorno, con los valores por defecto del proyecto.
    ///
    /// Un tick de 0 se eleva a 1: `tokio::time::interval` entra en pánico con un
    /// periodo de cero, y un bucle de descargas sin espera no es una configuración,
    /// es un incidente.
    #[must_use]
    pub fn from_env() -> Self {
        let defaults = Self::default();
        let tick_secs = env_or("BLOCKLIST_REFRESH_TICK_SECS", defaults.tick_secs).max(1);
        let http_timeout_secs =
            env_or("BLOCKLIST_HTTP_TIMEOUT_SECS", defaults.http_timeout_secs).max(1);
        Self {
            refresh_enabled: env_bool_or("BLOCKLIST_REFRESH_ENABLED", defaults.refresh_enabled),
            tick_secs,
            http_timeout_secs,
            max_entries_per_source: env_or(
                "BLOCKLIST_MAX_ENTRIES_PER_SOURCE",
                defaults.max_entries_per_source,
            ),
        }
    }
}

/// Descarga el cuerpo de un feed por HTTP(S).
///
/// El esquema se valida **antes** de construir la petición: `reqwest` acepta
/// `file://` y otros esquemas según sus features, y un feed `file://` apuntaría al
/// sistema de ficheros del contenedor.
///
/// # Seguridad
///
/// - **Sin redirects:** El cliente se configura con `redirect::Policy::none()`,
///   para que un feed que redireciona no puede uscar al otro lugar de la red内s.
/// - **SSRF prevention:** El host se valida; si es una IP literal, se rechazan
///   privadas (loopback, link-local, metadata service) y unspecified.
///   **Nota:** Para un hostname se **no** se resuelve DNS a IP para vetear SSRF
///   vía DNS rebinding (un dominio que redireciona a una IP privada en el tiempo).
///   Eso es una limitación documentada; un resolver de IP con allowlist/denylist
///   se haría needed para endurecer eso.
///
/// # Errors
///
/// Devuelve el motivo como `String` —va a `last_error`, que es texto para el
/// operador— si la URL no es válida, el esquema no es `http`/`https`, el host es
/// privado (cuando sea IP literal), la descarga falla, la respuesta no es `2xx`
/// o el cuerpo excede [`MAX_FEED_BYTES`].
pub async fn fetch_source(url: &str, timeout_secs: u64) -> Result<String, String> {
    let parsed = reqwest::Url::parse(url).map_err(|e| format!("URL inválida: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "esquema «{}» no so portado: el feed debe ser http o https",
            parsed.scheme()
        ));
    }

    // SSRF check: reject private/loopback/link-local/metadata when the host is
    // an IP literal. For hostnames, DNS resolution happens inside the request
    // and we cannot pre-check it without resolving first (which opens DNS
    // rebinding attack surface). Document the limitation.
    // El check se omite si `BLOCKLIST_ALLOW_PRIVATE_FEEDS=true` (útil para tests con wiremock).
    #[allow(clippy::collapsible_if)]
    // Nested ifs intentional: first checks host present, second parses as IP.
    if !allow_private_feeds() {
        if let Some(host) = parsed.host_str()
            && let Ok(ip) = std::net::IpAddr::from_str(host)
        {
            if is_private_or_local_ip(ip) {
                return Err(format!(
                    "el host «{host}» es una IP privada o reservada; no permitido"
                ));
            }
        }
        // For a hostname, se could resolve DNS and vetear SSRF, but that
        // introduces DNS rebinding vulnerabilities. We document the limitation
        // instead of pre-resolving.
    }

    // Build a client with no redirect following.
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("no se pudo construir el cliente HTTP: {e}"))?;

    let mut response = client
        .get(parsed)
        .send()
        .await
        .map_err(|e| format!("fallo al descargar el feed: {e}"))?;

    if !response.status().is_success() {
        return Err(format!("el feed respondió HTTP {}", response.status()));
    }

    // Stream the body with a hard limit, accumulating bytes up to MAX_FEED_BYTES.
    // Check Content-Length early if present to avoid downloading a huge body.
    #[allow(clippy::collapsible_if)]
    // Nested ifs: check header present, then parse as string, then as usize.
    if let Some(content_length) = response.headers().get("content-length")
        && let Ok(len_str) = content_length.to_str()
        && let Ok(len) = usize::from_str(len_str.trim())
        && len > MAX_FEED_BYTES
    {
        return Err(format!(
            "el feed excede el límite de {MAX_FEED_BYTES} bytes (Content-Length: {len})"
        ));
    }

    let mut body = String::new();
    let mut total_bytes = 0_usize;

    // Stream and accumulate with a limit.
    while let Ok(Some(chunk)) = response.chunk().await {
        total_bytes += chunk.len();
        if total_bytes > MAX_FEED_BYTES {
            return Err(format!(
                "el feed excede el límite de {MAX_FEED_BYTES} bytes (streamed: {total_bytes})"
            ));
        }
        let chunk_str = String::from_utf8(chunk.to_vec())
            .map_err(|_| "el cuerpo del feed no es UTF-8 válido".to_string())?;
        body.push_str(&chunk_str);
    }

    Ok(body)
}

/// Indica si una IP es privada, loopback, link-local, unspecified o del rango de
/// metadata service (169.254.0.0/16 en AWS).
#[must_use]
#[allow(
    clippy::decimal_bitwise_operands,
    clippy::identity_op,
    clippy::verbose_bit_mask
)]
fn is_private_or_local_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(addr) => {
            // Loopback: 127.0.0.0/8
            // Private link-local: 10.0.0.0/8
            // Private (RFC 1919): 172.16.0.0/12, 192.168.0.0/16, etc.
            // Metadata (AWS): 169.254.0.0/16
            // Unspecified: 0.0.0.0
            let octets = addr.octets();
            let is_private = (octets[0] == 127) // 127.0.0.0/8
                || (octets[0] == 10) // 10.0.0.0/8
                || ((octets[0] & 0xf0) == (172 & 0xf0) && (octets[0] & 0x0f) >= (172 & 0x0f)) // 172.16.0.0/12 rough check
                || ((octets[0] & 0xf0) == (192 & 0xf0) && (octets[1] & 0xf0) == (168 & 0xf0)) // 192.168.0.0/16 rough check
                || (octets[0] == 169 && octets[1] == 254) // 169.254.0.0/16
                || (octets == [0, 0, 0, 0]); // 0.0.0.0

            is_private
        },
        std::net::IpAddr::V6(addr) => {
            // Loopback: ::1
            // Link-local: fe80::/10
            // Private ranges: fc00::/7
            // ::ffff:127.* (mapped IPv4)
            let segments = addr.segments();
            let is_loopback = addr == std::net::Ipv6Addr::LOCALHOST;
            let is_link_local = (segments[0] & 0xffc0) == 0xfe80; // fe80::/10
            let is_private_fc00 = (segments[0] & 0xff80) == 0xfc00; // fc00::/7
            let is_mapped_ipv4 = (segments[0] & 0xffff) == 0xffff
                && (segments[1] & 0xffff) == 0x0000
                && (segments[2] & 0xffff) == 0x0000
                && (segments[3] & 0xffff) == 0x0000
                && (segments[4] & 0xffff) == 0x0000
                && (segments[5] & 0xffff) == 0x0000
                && (segments[6] & 0xff00) == 0x7f00; // ::ffff:127.*

            is_loopback || is_link_local || is_private_fc00 || is_mapped_ipv4
        },
    }
}

/// Parsea las líneas de un feed y devuelve las redes canonizadas.
///
/// Ignora las líneas vacías y las que empiezan por `#` o `;`. Una línea que no
/// parsea como IP/CIDR se **descarta** con un `warn!` y el resto del feed sigue
/// —una línea corrupta no puede tirar un feed entero—. Duplicados (incluida la
/// forma sin máscara y su `/32`) se colapsan, y el conjunto se corta en
/// `max_entries` con un `warn!` si lo excede.
#[must_use]
pub fn parse_feed_lines<'a, I>(lines: I, max_entries: usize) -> Vec<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut seen = HashSet::new();
    let mut networks = Vec::new();
    let mut skipped = 0_usize;
    let mut overflow = 0_usize;

    for line in lines {
        let candidate = line.trim();
        if candidate.is_empty() || candidate.starts_with('#') || candidate.starts_with(';') {
            continue;
        }
        let Ok(network) = candidate.parse::<ipnetwork::IpNetwork>() else {
            skipped += 1;
            warn!("línea de feed descartada: «{candidate}» no es una IP ni un CIDR");
            continue;
        };
        let rendered = network.to_string();
        if !seen.insert(rendered.clone()) {
            continue;
        }
        if networks.len() >= max_entries {
            overflow += 1;
            continue;
        }
        networks.push(rendered);
    }

    if skipped > 0 {
        warn!("feed parseado con {skipped} línea(s) inválida(s) descartada(s)");
    }
    if overflow > 0 {
        warn!(
            "feed truncado a {max_entries} entradas: {overflow} quedaron fuera del límite \
             `BLOCKLIST_MAX_ENTRIES_PER_SOURCE`"
        );
    }
    networks
}

/// Descarga y parsea el feed de una fuente.
///
/// # Errors
///
/// Devuelve el motivo como `String` si la descarga falla o si el feed no trae
/// ninguna entrada válida —un feed vacío no debe vaciar la lista de la fuente—.
async fn fetch_and_parse(
    source: &BlocklistSource,
    config: BlocklistConfig,
) -> Result<Vec<String>, String> {
    let body = fetch_source(&source.url, config.http_timeout_secs).await?;
    let networks = parse_feed_lines(body.lines(), config.max_entries_per_source);
    if networks.is_empty() {
        return Err("el feed no trajo ninguna entrada válida".to_string());
    }
    Ok(networks)
}

/// Sincroniza una fuente: descarga, parsea, persiste y refresca la instantánea.
///
/// El refresco está **serializado** por el lock de [`AppState`], de modo que el
/// scheduler y un refresco manual sobre la misma fuente no se pisan.
///
/// Devuelve `Ok` cuando el ciclo se completó —**incluido** el caso de un feed que
/// falló: entonces la fuente vuelve con `status=failed` y `last_error` puestos, y
/// la última instantánea buena sigue activa—. Sólo un fallo de base de datos o una
/// fuente inexistente viajan como `Err`.
///
/// Si la DB se actualiza bien pero la recarga de la instantánea en memoria falla,
/// **no** se convierte el éxito en error: se loguea un `warn!` y devuelve el
/// fuente leído (la DB es la fuente de verdad; el store es el cache).
///
/// # Errors
///
/// Devuelve [`AppError::NotFound`] si la fuente no existe y un error de base de
/// datos si la escritura o la recarga de la instantánea fallan.
pub async fn refresh_source(
    app_state: &AppState,
    source_id: i64,
) -> Result<BlocklistSource, AppError> {
    let _guard = app_state.blocklist.refresh_lock.lock().await;
    let source = BlocklistSource::read(&app_state.pool, source_id).await?;

    match fetch_and_parse(&source, app_state.blocklist.config).await {
        Ok(networks) => {
            let inserted = bulk_replace(&app_state.pool, source.id, &networks).await?;
            let updated =
                BlocklistSource::mark_refresh_success(&app_state.pool, source.id, inserted).await?;
            // B2: If store refresh fails, treat as success with warning (DB is source of truth).
            match app_state.blocklist.store.refresh(&app_state.pool).await {
                Ok(()) => {
                    info!(
                        "Blocklist «{}» sincronizada: {inserted} entradas",
                        updated.name
                    );
                },
                Err(e) => {
                    warn!(
                        "Blocklist «{}»: DB actualizada pero store refresh falló: {e}",
                        updated.name
                    );
                },
            }
            Ok(updated)
        },
        Err(message) => {
            warn!(
                "Blocklist «{}»: refresco fallido, se conserva la última data buena: {message}",
                source.name
            );
            let updated =
                BlocklistSource::mark_refresh_failure(&app_state.pool, source.id, &message).await?;
            Ok(updated)
        },
    }
}

/// Refresca las fuentes habilitadas cuyo intervalo venció.
///
/// Es el cuerpo de un tick del scheduler. Devuelve cuántas fuentes se intentaron
/// refrescar, que es lo que se registra en el log del tick.
pub async fn refresh_due_sources(app_state: &AppState) -> usize {
    let sources = match BlocklistSource::read_all_enabled(&app_state.pool).await {
        Ok(sources) => sources,
        Err(e) => {
            warn!("no se pudieron leer las fuentes de blocklist: {e}");
            return 0;
        },
    };
    let now = Utc::now();
    let mut refreshed = 0_usize;
    for source in sources {
        if !source.is_due(now) {
            continue;
        }
        refreshed += 1;
        match refresh_source(app_state, source.id).await {
            Ok(updated) => debug!(
                "Blocklist «{}» refrescada (status={}, entradas={})",
                updated.name, updated.status, updated.entry_count
            ),
            Err(e) => warn!("Blocklist «{}»: refresco abortado: {e}", source.name),
        }
    }
    refreshed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Líneas válidas, comentarios (`#` y `;`) y vacías: sólo las válidas se cargan
    /// y las que no traen máscara se canonizan.
    #[test]
    fn parse_feed_lines_keeps_only_valid_lines() {
        let parsed = parse_feed_lines(
            [
                "# cabecera de FireHOL",
                "",
                "10.0.0.0/8",
                "   ",
                "; otro comentario",
                "192.168.1.100",
                "2001:db8::/32",
            ],
            100,
        );
        assert_eq!(
            parsed,
            vec!["10.0.0.0/8", "192.168.1.100/32", "2001:db8::/32"]
        );
    }

    /// Una línea inválida se descarta con warning y el resto del feed sigue.
    #[test]
    fn parse_feed_lines_skips_invalid_lines() {
        let parsed = parse_feed_lines(
            [
                "10.0.0.0/8",
                "999.999.999.999",
                "192.168.1.0/24",
                "no-es-una-red",
            ],
            100,
        );
        assert_eq!(
            parsed,
            vec!["10.0.0.0/8", "192.168.1.0/24"],
            "las líneas válidas se cargan; las inválidas se descartan sin abortar"
        );
    }

    /// Una IP suelta se canoniza a `/32` (y a `/128` en IPv6).
    #[test]
    fn parse_feed_lines_canonicalizes_bare_ips() {
        let parsed = parse_feed_lines(["1.2.3.4", "2001:db8::1"], 100);
        assert_eq!(parsed, vec!["1.2.3.4/32", "2001:db8::1/128"]);
    }

    /// Los duplicados —incluida la IP suelta y su `/32`— se colapsan.
    #[test]
    fn parse_feed_lines_dedupes() {
        let parsed = parse_feed_lines(["1.2.3.4", "1.2.3.4/32", "1.2.3.4"], 100);
        assert_eq!(parsed, vec!["1.2.3.4/32"]);
    }

    /// El tope de entradas se respeta y el excedente se descarta.
    #[test]
    fn parse_feed_lines_respects_max_entries() {
        let lines: Vec<String> = (0..5).map(|i| format!("10.0.0.{i}")).collect();
        let parsed = parse_feed_lines(lines.iter().map(String::as_str), 3);
        assert_eq!(parsed.len(), 3, "el límite recorta el feed");
        assert_eq!(parsed, vec!["10.0.0.0/32", "10.0.0.1/32", "10.0.0.2/32"]);
    }

    /// Un feed sin una sola línea válida devuelve el conjunto vacío; la política
    /// de «feed vacío = fallo» vive en el refresco, no en el parser.
    #[test]
    fn parse_feed_lines_empty_input_is_empty() {
        assert!(parse_feed_lines(std::iter::empty(), 100).is_empty());
        assert!(parse_feed_lines(["# solo comentarios", ""], 100).is_empty());
    }

    /// La descarga rechaza los esquemas que no sean `http`/`https` antes de
    /// construir la petición.
    #[tokio::test]
    async fn fetch_source_rejects_non_http_schemes() {
        for url in [
            "ftp://x.test/feed.txt",
            "file:///etc/passwd",
            "no-es-una-url",
        ] {
            assert!(
                fetch_source(url, 1).await.is_err(),
                "«{url}» no debe aceptarse como feed"
            );
        }
    }

    /// Un feed servido por HTTP se descarga y se parsea entero (servidor local del
    /// harness, sin red externa). Nota: wiremock corre en `127.0.0.1`, que es una
    /// IP privada, así que se necesita `BLOCKLIST_ALLOW_PRIVATE_FEEDS=true` pa que
    /// no rechace el test (en producción la IP privada would fallar).
    #[tokio::test]
    async fn fetch_source_downloads_a_feed() {
        // Permite las IP privadas para que wiremock (127.0.0.1) no rechace.
        // Es safe en test context (par test is sequential por file).
        unsafe { std::env::set_var("BLOCKLIST_ALLOW_PRIVATE_FEEDS", "true") };

        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/feed.txt"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_string("# feed de prueba\n1.2.3.0/24\n"),
            )
            .mount(&server)
            .await;

        let body = fetch_source(&format!("{}/feed.txt", server.uri()), 5)
            .await
            .expect("descargar el feed");
        let networks = parse_feed_lines(body.lines(), 100);
        assert_eq!(networks, vec!["1.2.3.0/24"]);
    }

    /// Una respuesta de error HTTP se reporta y no produce entradas. Nota: wiremock
    /// corre en `127.0.0.1`, que es una IP privada, así que se necesita
    /// `BLOCKLIST_ALLOW_PRIVATE_FEEDS=true` pa que no rechace el test (en producción
    /// la IP privada would fallar).
    #[tokio::test]
    async fn fetch_source_reports_http_errors() {
        // Permite las IP privadas para que wiremock (127.0.0.1) no rechace.
        // Es safe en test context (par test is sequential por file).
        unsafe { std::env::set_var("BLOCKLIST_ALLOW_PRIVATE_FEEDS", "true") };

        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(500))
            .mount(&server)
            .await;

        let error = fetch_source(&format!("{}/feed.txt", server.uri()), 5)
            .await
            .err();
        assert!(
            error.as_ref().is_some_and(|e| e.contains("500")),
            "el error debe nombrar el código HTTP; error: {error:?}"
        );
    }
}
