//! # Modelo de reglas de filtrado
//!
//! Define [`Rule`], [`NewRule`], [`UpdateRule`] y [`CacheRule`].
//! Las reglas determinan si una petición HTTP debe ser permitida,
//! denegada y/o almacenada en la base de datos.
//!
//! [`CacheRule`] envuelve una [`Rule`] con su conjunto de condiciones
//! precompilado —cada una con su patrón y la pipeline de transformaciones— para
//! el matcheo rápido en memoria.

use crate::constants::DEFAULT_LIMIT;
use crate::constants::DEFAULT_PAGE;
use crate::models::NewRequest;
use crate::models::condition::{self, Collection, Condition, Operator};
use crate::models::error::AppError;
use crate::models::ip_list::IpListStore;
use crate::models::transformation::TransformationPipeline;
use aho_corasick::AhoCorasick;
use chrono::{DateTime, Utc};
use ipnetwork::IpNetwork;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sqlx::{Error, Row, SqliteConnection, SqlitePool, query, sqlite::SqliteRow};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::net::IpAddr;
use tracing::{debug, error, warn};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Rule {
    pub id: i32,
    pub name: String,
    pub description: String,
    pub weight: i32,
    pub mode: String,
    pub pipeline: String,
    /// La especificación `t:` de transformaciones que se aplica al valor de la
    /// petición antes de compararlo con el patrón. La cadena vacía es la
    /// pipeline vacía: el valor no se toca.
    pub transformations: String,
    pub allow: bool,
    pub is_tor: Option<bool>,
    pub ip_address: Option<String>,
    pub protocol: Option<String>,
    pub fqdn: Option<String>,
    pub path: Option<String>,
    pub query: Option<String>,
    pub city_name: Option<String>,
    pub country_name: Option<String>,
    pub country_code: Option<String>,
    pub user_agent: Option<String>,
    pub method: Option<String>,
    pub referer: Option<String>,
    pub content_type: Option<String>,
    pub accept_language: Option<String>,
    pub x_request_id: Option<String>,
    pub rate_limit_profile_id: Option<i32>,
    pub rate_limit_profile_name: Option<String>,
    pub active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct RuleInfoCounts {
    pub total: i64,
    pub active: i64,
}

#[derive(Debug, Clone)]
pub struct CacheRule {
    pub rule: Rule,
    /// El conjunto ordenado de condiciones de la regla. En **producción**
    /// ([`CacheRule::read_all_active`]) se **lee** de la tabla `rule_conditions`
    /// ([`Rule::read_conditions`]), que es la fuente persistida del matcheo; la
    /// proyección desde los 14 campos de [`Rule`]
    /// ([`crate::models::condition::project`]) es la que usa la **escritura**
    /// ([`Rule::write_conditions`]) para poblar esa tabla, y el constructor en
    /// memoria [`CacheRule::from_rule`]. Un conjunto vacío es una regla neutral;
    /// [`CacheRule::evaluate`] lo recorre en AND con cortocircuito.
    pub conditions: Vec<Condition>,
}

/// Resultado de evaluar una regla contra una petición.
///
/// La evidencia es el mapa `campo restringido → valor transformado que se
/// comparó`. Se obtiene del MISMO recorrido que decide `matched`
/// ([`CacheRule::evaluate`]).
#[derive(Debug, Clone, Default)]
pub struct MatchOutcome {
    /// Si la regla casa la petición.
    pub matched: bool,
    /// La evidencia del matcheo: por cada campo que la regla restringe y que
    /// casó, el valor transformado que se comparó. Es `None` cuando la regla
    /// **no** casa, cuando la pipeline es vacía o cuando la regla no restringe
    /// ninguno de los 14 campos.
    pub evidence: Option<BTreeMap<String, String>>,
}

impl CacheRule {
    /// Construye un `CacheRule` con los regex precompilados desde una [`Rule`] y
    /// una pipeline de transformaciones **ya resuelta**.
    ///
    /// Es el constructor común de [`CacheRule::from_rule`] y
    /// [`CacheRule::read_all_active`]; existe para que la especificación se
    /// parsee **una sola vez** por fila.
    fn from_rule_and_pipeline(rule: &Rule, transformations: &TransformationPipeline) -> Self {
        Self {
            rule: rule.clone(),
            conditions: condition::project(rule, transformations),
        }
    }

    /// Construye un `CacheRule` con los regex precompilados desde una [`Rule`].
    ///
    /// La especificación de transformaciones se resuelve con
    /// [`TransformationPipeline::parse`], y una que no se pueda leer cae a la
    /// pipeline vacía ([`TransformationPipeline::default`]), de modo que esta
    /// función es **total**. Es el camino de las reglas construidas a mano —los
    /// tests y la conversión [`From<Rule>`]—; el camino de **producción** es
    /// [`CacheRule::read_all_active`], que es donde la fila con una
    /// especificación irresoluble se **excluye** de la caché en vez de degradarla
    /// en silencio a la pipeline vacía.
    #[must_use]
    pub fn from_rule(rule: &Rule) -> Self {
        Self::from_rule_and_pipeline(
            rule,
            &TransformationPipeline::parse(&rule.transformations).unwrap_or_default(),
        )
    }

    /// Lee todas las reglas activas desde la base de datos.
    ///
    /// Cada fila pasa por [`TransformationPipeline::parse`]: una especificación
    /// que no se pueda leer **excluye** la regla de la caché —no la degrada— y
    /// emite un `error!` que nombra la regla y el token. Cargarla con las
    /// transformaciones que sí se reconocen, o con ninguna, la haría decidir algo
    /// distinto de lo que su autor escribió, que es el fallo silencioso que se
    /// evita.
    ///
    /// El conjunto de condiciones de cada regla se construye **leyendo
    /// `rule_conditions`** ordenado por `position` ([`Rule::read_conditions`]), no
    /// proyectando los 14 campos en memoria: la tabla es la fuente persistida del
    /// matcheo. La proyección desde esas filas es equivalente a la de los 14
    /// campos y la columna `is_tor` —la escritura usa la misma proyección—, de
    /// modo que la decisión y la evidencia no cambian. La colección `is_tor` es
    /// una condición más del conjunto, evaluada en AND con las demás.
    ///
    /// Una fila irresoluble **no** hace que la función devuelva `Err`: se excluye
    /// y el resto de reglas se carga con normalidad.
    ///
    /// # Errors
    ///
    /// Returns an error if the database query fails.
    pub async fn read_all_active(
        pool: &SqlitePool,
        store: &IpListStore,
    ) -> Result<Vec<Self>, Error> {
        let sql = "SELECT * FROM rules WHERE active = 1 ORDER BY weight ASC";
        let rows = query(sql).fetch_all(pool).await?;

        let mut rules = Vec::with_capacity(rows.len());
        for row in &rows {
            let rule = Rule::from_row(row);
            match TransformationPipeline::parse(&rule.transformations) {
                Ok(_) => {
                    let conditions = Rule::read_conditions(pool, rule.id, store).await?;
                    rules.push(Self { rule, conditions });
                },
                Err(parse_error) => {
                    error!(
                        rule_id = rule.id,
                        rule_name = %rule.name,
                        token = parse_error.token(),
                        "regla excluida de la caché: su especificación de \
                         transformaciones no se puede leer: {parse_error}"
                    );
                },
            }
        }

        Ok(rules)
    }

    /// Evalúa la regla contra una petición y devuelve el resultado **y** su
    /// evidencia.
    ///
    /// Es el **único** recorrido del matcheo: recorre el conjunto ordenado de
    /// condiciones —cada una por [`CacheRule::condition_matches`]— y de ese mismo
    /// recorrido salen tanto `matched` como la evidencia. NO existe un segundo
    /// recorrido que reevalúe las condiciones:
    /// dos recorridos divergirían y la evidencia dejaría de describir la decisión
    /// que de verdad se tomó (lo verifica la tarea 5.3 del change).
    ///
    /// El conjunto se evalúa en AND con **cortocircuito**: la primera condición
    /// que no casa detiene el recorrido.
    ///
    /// La evidencia es `Some` **solo** cuando la regla **casa**, la pipeline es no
    /// vacía **y** la regla restringe al menos uno de los 14 campos: con la
    /// pipeline vacía nadie inserta nada en el mapa, y con la pipeline no vacía pero
    /// sin ninguna condición tampoco. Y una regla que **no** casa devuelve `None`
    /// aunque alguna condición evaluada antes de la primera que falló haya casado:
    /// el cortocircuito hace que la evidencia describa la decisión que de verdad se
    /// tomó.
    #[must_use]
    pub fn evaluate(&self, request: &NewRequest) -> MatchOutcome {
        // La evidencia se acumula en el MISMO recorrido que decide `matched`.
        let mut evidence = BTreeMap::new();
        // Si CUALQUIERA de las condiciones devuelve 'false', el metodo devuelve
        // 'false' y se detiene: la cadena `&&` y este recorrido cortocircuitan igual.
        let mut fields_matched = true;
        for condition in &self.conditions {
            if !self.condition_matches(condition, request, &mut evidence) {
                fields_matched = false;
                break;
            }
        }
        let matched = fields_matched;

        MatchOutcome {
            matched,
            // La clave solo existe cuando hay algo que decir: un mapa vacío se
            // colapsa a `None` para que el evento no lleve un objeto vacío. Y una
            // regla que NO casa no emite evidencia aunque alguna condición evaluada
            // antes de la primera que falló haya casado: el cortocircuito hace que
            // la evidencia describa la decisión que de verdad se tomó.
            evidence: if !matched || evidence.is_empty() {
                None
            } else {
                Some(evidence)
            },
        }
    }

    /// Indica si la regla casa la petición.
    ///
    /// Es un envoltorio de [`CacheRule::evaluate`]: su resultado es exactamente
    /// `self.evaluate(request).matched`.
    #[must_use]
    pub fn matches(&self, request: &NewRequest) -> bool {
        self.evaluate(request).matched
    }

    /// Evalúa **una** condición contra la petición.
    ///
    /// Es el **único** punto de decisión del matcheo: [`CacheRule::evaluate`] lo
    /// invoca una vez por cada condición del conjunto. El contrato es:
    ///
    /// - la colección **está** en la petición → la pipeline de la condición se
    ///   aplica **al valor de la petición** —nunca al patrón, que se usa tal como
    ///   se compiló— y el operador decide sobre el resultado. Si casa y la
    ///   pipeline no está vacía, el valor **transformado** que se comparó queda en
    ///   `evidence` bajo [`crate::models::condition::Collection::field_name`];
    /// - la colección **no** está en la petición → la condición NO se cumple
    ///   (`false`) y se emite un `debug!` que nombra el campo y la regla, de modo
    ///   que el descarte no sea mudo. La pipeline no se aplica a un valor ausente.
    ///
    /// La colección booleana `is_tor` es la excepción: su valor no viene de
    /// `request_value` sino de [`NewRequest::is_tor`]. Decide el operador:
    /// `@truthy` cumple con `Some(true)`; `Some(false)` y `None` no cumplen y
    /// emiten el `debug!`; cualquier otro operador sobre `is_tor` es incoherente y
    /// no casa. La pipeline es vacía y la colección **no** anota evidencia.
    ///
    /// Las colecciones que la regla **no** restringe no generan condición: su
    /// ausencia del conjunto es el brazo neutral. Con la pipeline vacía
    /// [`TransformationPipeline::apply`] devuelve
    /// [`std::borrow::Cow::Borrowed`] y `evidence` no se toca: el matcheo queda
    /// byte a byte como estaba.
    #[allow(clippy::too_many_lines)]
    fn condition_matches(
        &self,
        condition: &Condition,
        request: &NewRequest,
        evidence: &mut BTreeMap<String, String>,
    ) -> bool {
        // La colección booleana `is_tor` no se resuelve por
        // [`Collection::request_value`], que devuelve texto, sino desde el
        // booleano de la petición. **Decide el operador**: `@truthy` cumple con
        // `Some(true)`; `Some(false)` y la ausencia (`None`) NO cumplen y emiten
        // el `debug!` que nombra la colección y la regla —la ausencia es el brazo
        // fail-open, hermano del de los campos ausentes—. Cualquier **otro**
        // operador sobre `is_tor` es incoherente con la colección —la autoría lo
        // rechaza y la lectura lo descarta— y no casa, con diagnóstico, en vez de
        // casar por el mero hecho de ser `IsTor`. La pipeline es vacía por
        // contrato: un booleano no se transforma. La colección NO anota evidencia
        // (decisión explícita, revisable): la forma del evento de auditoría no
        // cambia.
        if condition.collection == Collection::IsTor {
            if matches!(condition.operator, Operator::Truthy) {
                if request.is_tor == Some(true) {
                    return true;
                }
                debug!(
                    field = condition.collection.field_name(),
                    key = ?condition.key,
                    rule_id = self.rule.id,
                    rule_name = %self.rule.name,
                    "condición no cumplida: la petición no es Tor (o no se sabe)"
                );
                return false;
            }
            // Cualquier otro operador —`@rx` y los seis de cadena— es incoherente
            // con la colección booleana: la autoría lo rechaza y la lectura lo
            // descarta, así que aquí no casa, con el mismo diagnóstico. La
            // decisión no ramifica por variante: basta con no ser `@truthy`.
            debug!(
                field = condition.collection.field_name(),
                operator = condition.operator.name(),
                key = ?condition.key,
                rule_id = self.rule.id,
                rule_name = %self.rule.name,
                "condición no cumplida: operador incoherente con la colección booleana"
            );
            return false;
        }
        let Some(value) = condition
            .collection
            .request_value(request, condition.key.as_deref())
        else {
            debug!(
                field = condition.collection.field_name(),
                key = ?condition.key,
                rule_id = self.rule.id,
                rule_name = %self.rule.name,
                "condición no cumplida: la petición no trae el valor"
            );
            return false;
        };
        let transformed = condition.pipeline.apply(value);
        let matched = match &condition.operator {
            Operator::Rx(regex) => regex.is_match(&transformed),
            // Los cuatro operadores de cadena comparan el valor **ya
            // transformado** con su patrón literal, **sensibles a mayúsculas**:
            // no se compilan ni se aplica la pipeline al patrón. La comparación
            // insensible se obtiene con la transformación `t:lowercase` sobre el
            // valor (D4).
            Operator::Contains(pattern) => transformed.contains(pattern.as_str()),
            Operator::Streq(pattern) => transformed.as_ref() == pattern.as_str(),
            Operator::BeginsWith(pattern) => transformed.starts_with(pattern.as_str()),
            Operator::EndsWith(pattern) => transformed.ends_with(pattern.as_str()),
            // `@within`: el valor es la **aguja** y el patrón el **pajar** (la
            // lista de elementos, inverso de `@contains`). Casa si el valor es
            // igual a alguno de los elementos **recortados** de espacios. Una
            // lista con un elemento **vacío** (una coma suelta) no casa ningún
            // valor —no es un comodín—: se exige que **todos** los elementos
            // recortados sean no vacíos antes de comparar.
            Operator::Within(items) => {
                // Dos pasadas **sin asignación**: la primera exige que todos los
                // elementos recortados sean no vacíos (una coma suelta anula la
                // condición, no es un comodín) y la segunda busca la igualdad.
                // Evita construir un `Vec` en cada evaluación de cada petición (D9).
                let value = transformed.as_ref();
                items.iter().all(|item| !item.trim().is_empty())
                    && items.iter().any(|item| item.trim() == value)
            },
            // `@unconditionalMatch` casa cualquier valor de la colección
            // **presente**; la colección ausente se resolvió antes (fail-open,
            // D2).
            Operator::UnconditionalMatch => true,
            // `-- @truthy`: solo es válido para `is_tor` (validado arriba);
            // cualquier operador booleano sobre colección de texto es incoherente
            // y no casa. La lectura ya descarta esas filas.
            //
            // `-- @validateUtf8Encoding`: nunca casa en texto porque `String`
            // garantiza codificación UTF-8 por diseño (limitación D3).
            Operator::Truthy | Operator::ValidateUtf8Encoding => false,
            // ── F2c-3: comparadores numéricos ──
            // Parseo estricto i64 del valor transformado (recortado).
            // Si el valor no es un entero válido → no casa + debug! (fail-safe,
            // coherente con @ipMatch y el resto del motor).
            Operator::Gt(threshold) => transformed.trim().parse::<i64>().map_or_else(
                |_| {
                    debug!(
                        field = condition.collection.field_name(),
                        key = ?condition.key,
                        value = %transformed,
                        rule_id = self.rule.id,
                        rule_name = %self.rule.name,
                        "condición no cumplida: el valor no es un entero válido para @gt"
                    );
                    false
                },
                |val| val > *threshold,
            ),
            Operator::Ge(threshold) => transformed.trim().parse::<i64>().map_or_else(
                |_| {
                    debug!(
                        field = condition.collection.field_name(),
                        key = ?condition.key,
                        value = %transformed,
                        rule_id = self.rule.id,
                        rule_name = %self.rule.name,
                        "condición no cumplida: el valor no es un entero válido para @ge"
                    );
                    false
                },
                |val| val >= *threshold,
            ),
            Operator::Lt(threshold) => transformed.trim().parse::<i64>().map_or_else(
                |_| {
                    debug!(
                        field = condition.collection.field_name(),
                        key = ?condition.key,
                        value = %transformed,
                        rule_id = self.rule.id,
                        rule_name = %self.rule.name,
                        "condición no cumplida: el valor no es un entero válido para @lt"
                    );
                    false
                },
                |val| val < *threshold,
            ),
            Operator::Le(threshold) => transformed.trim().parse::<i64>().map_or_else(
                |_| {
                    debug!(
                        field = condition.collection.field_name(),
                        key = ?condition.key,
                        value = %transformed,
                        rule_id = self.rule.id,
                        rule_name = %self.rule.name,
                        "condición no cumplida: el valor no es un entero válido para @le"
                    );
                    false
                },
                |val| val <= *threshold,
            ),
            Operator::Eq(threshold) => transformed.trim().parse::<i64>().map_or_else(
                |_| {
                    debug!(
                        field = condition.collection.field_name(),
                        key = ?condition.key,
                        value = %transformed,
                        rule_id = self.rule.id,
                        rule_name = %self.rule.name,
                        "condición no cumplida: el valor no es un entero válido para @eq"
                    );
                    false
                },
                |val| val == *threshold,
            ),
            // ── F2c-3: validadores de formato ──
            Operator::ValidateByteRange(ranges) => {
                let bytes = transformed.as_bytes();
                let mut any_outside = false;
                for byte in bytes {
                    let in_range = ranges
                        .iter()
                        .any(|(min, max)| *byte >= *min && *byte <= *max);
                    if !in_range {
                        any_outside = true;
                        break;
                    }
                }
                any_outside
            },
            Operator::ValidateUrlEncoding => {
                let bytes = transformed.as_bytes();
                let mut malformed = false;
                let mut i = 0;
                while i < bytes.len() {
                    if bytes[i] == b'%' {
                        if i + 2 >= bytes.len() {
                            malformed = true;
                            break;
                        }
                        let c1 = bytes[i + 1];
                        let c2 = bytes[i + 2];
                        let is_hex = |c: u8| c.is_ascii_hexdigit();
                        if !is_hex(c1) || !is_hex(c2) {
                            malformed = true;
                            break;
                        }
                        i += 3;
                    } else {
                        i += 1;
                    }
                }
                malformed
            },
            // `@pm`: casa si el valor transformado **contiene alguno** de los
            // patrones. El autómata ya se construyó —insensible a mayúsculas
            // ASCII— al compilar la condición: aquí no se compila ni se parte
            // nada. El patrón **no** se toca; la comparación es la que ignora la
            // caja.
            Operator::Pm { matcher, .. } => matcher.is_match(transformed.as_ref()),
            // `@ipMatch`: el valor transformado, interpretado como dirección IP,
            // debe pertenecer a alguna de las redes. Un valor que no es una
            // dirección IP resoluble **no casa** y emite el `debug!` que nombra la
            // colección, el **valor descartado** y la regla: es el brazo fail-open,
            // hermano del de la colección ausente (D7).
            Operator::IpMatch(networks) => transformed.parse::<IpAddr>().map_or_else(
                |_| {
                    debug!(
                        field = condition.collection.field_name(),
                        key = ?condition.key,
                        value = %transformed,
                        rule_id = self.rule.id,
                        rule_name = %self.rule.name,
                        "condición no cumplida: el valor no es una dirección IP"
                    );
                    false
                },
                |ip| networks.iter().any(|network| network.contains(ip)),
            ),
            // `@ipMatchF`: igual que `@ipMatch`, el valor transformado, interpretado
            // como dirección IP, debe pertenecer a alguna de las redes de la lista
            // gestionada por la app. Un valor que no es una dirección IP resoluble
            // **no casa** y emite el `debug!` que nombra la colección, el **valor
            // descartado** y la regla. El conjunto vacío de la lista (ausente en la
            // instantánea) tampoco casa, con la misma diagnóstico.
            Operator::IpMatchF { networks, .. } => transformed.parse::<IpAddr>().map_or_else(
                |_| {
                    debug!(
                        field = condition.collection.field_name(),
                        key = ?condition.key,
                        value = %transformed,
                        rule_id = self.rule.id,
                        rule_name = %self.rule.name,
                        "condición no cumplida: el valor no es una dirección IP"
                    );
                    false
                },
                |ip| networks.iter().any(|network| network.contains(ip)),
            ),
        };
        if matched && !condition.pipeline.is_empty() {
            // La evidencia usa la clave compuesta `campo[clave]` para las
            // colecciones con clave y el nombre del campo en cualquier otro caso.
            let key = match (
                condition.collection.requires_key(),
                condition.key.as_deref(),
            ) {
                (true, Some(k)) => {
                    format!("{}[{}]", condition.collection.field_name(), k)
                },
                _ => condition.collection.field_name().to_string(),
            };
            evidence.insert(key, transformed.into_owned());
        }
        matched
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct NewRule {
    pub name: String,
    pub description: Option<String>,
    pub weight: Option<i32>,
    pub mode: Option<String>,
    pub pipeline: Option<String>,
    /// La especificación `t:` de transformaciones de la regla. Ausente o vacía
    /// es la pipeline vacía.
    pub transformations: Option<String>,
    pub allow: Option<bool>,
    pub is_tor: Option<bool>,
    pub ip_address: Option<String>,
    pub protocol: Option<String>,
    pub fqdn: Option<String>,
    pub path: Option<String>,
    pub query: Option<String>,
    pub city_name: Option<String>,
    pub country_name: Option<String>,
    pub country_code: Option<String>,
    pub user_agent: Option<String>,
    pub method: Option<String>,
    pub referer: Option<String>,
    pub content_type: Option<String>,
    pub accept_language: Option<String>,
    pub x_request_id: Option<String>,
    pub rate_limit_profile_id: Option<i32>,
    pub active: Option<bool>,
    /// Lista ordenada de condiciones de la autoría avanzada. Ausente o nula
    /// significa **modo simple**: el conjunto se proyecta desde los 14 campos.
    /// Presente significa **modo avanzado**: la lista es el conjunto persistido.
    /// Este campo se valida y se persiste en la tabla `rule_conditions` cuando
    /// está presente.
    #[serde(default)]
    pub conditions: Option<Vec<ConditionInput>>,
}

/// Representación de entrada de una condición de la autoría avanzada.
///
/// Es la forma serializable/deserializable de una condición: la colección por
/// nombre, la clave opcional, la pipeline, el operador y el patrón. El validador
/// la convierte en una [`Condition`] compilada y se persiste en la tabla
/// `rule_conditions` cuando está presente.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ConditionInput {
    pub collection: String,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub transformations: String,
    #[serde(default)]
    pub operator: Option<String>,
    pub pattern: String,
}

impl From<&Condition> for ConditionInput {
    /// Proyecta una condición compilada a su forma serializable.
    ///
    /// La representación es la misma que la de entrada —`collection`, `key`,
    /// `transformations`, `operator` y `pattern`—, de modo que el ciclo
    /// lectura→edición es estable: lo que se lee se puede reenviar tal cual.
    /// La pipeline viaja en su especificación canónica
    /// ([`TransformationPipeline::spec`]) y el operador en su nombre canónico
    /// ([`Operator::name`]): `@rx` con el patrón, o `@truthy` con patrón vacío
    /// para `is_tor`.
    fn from(condition: &Condition) -> Self {
        // El patrón lo sirve el propio operador ([`Operator::pattern`]): es la
        // representación única y no hay `match` que ramifique por variante.
        Self {
            collection: condition.collection.field_name().to_string(),
            key: condition.key.clone(),
            transformations: condition.pipeline.spec().to_string(),
            operator: Some(condition.operator.name().to_string()),
            pattern: condition.operator.pattern().into_owned(),
        }
    }
}

/// Construye un operador `@pm` desde su patrón crudo: parte por **espacios en
/// blanco**, descarta los elementos vacíos y construye el autómata **una sola
/// vez**, junto a los patrones que reconoce.
///
/// Los patrones se guardan junto al autómata porque el autómata **no los
/// expone**: es la única forma de que [`Operator::pattern`] devuelva el patrón
/// canónico. El autómata es **insensible a mayúsculas ASCII**, que es la
/// divergencia deliberada con Coraza (los patrones se conservan tal como se
/// escribieron; la comparación es la que ignora la caja).
///
/// Un patrón que no deje **ningún** elemento se rechaza: un `@pm` sin patrones
/// casaría nada en unos sitios y todo en otros. Coraza admite los elementos
/// vacíos; aquí se descartan y el patrón resultante vacío es un error de entrada.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] si el patrón no deja ningún elemento o si
/// el autómata no se puede construir.
fn pm_from_pattern(collection: Collection, pattern: &str) -> Result<Operator, AppError> {
    // `split_whitespace` parte por espacios y **no produce elementos vacíos**:
    // `"curl  wget   nikto"` da tres elementos y `"   "` no da ninguno.
    let patterns: Vec<String> = pattern.split_whitespace().map(str::to_string).collect();
    if patterns.is_empty() {
        return Err(AppError::InvalidInput(format!(
            "el operador «@pm» de la condición «{}» exige al menos un patrón",
            collection.field_name()
        )));
    }
    let matcher = AhoCorasick::builder()
        .ascii_case_insensitive(true)
        .build(&patterns)
        .map_err(|error| {
            AppError::InvalidInput(format!(
                "el patrón de «@pm» de la condición «{}» no se puede compilar: {error}",
                collection.field_name()
            ))
        })?;
    Ok(Operator::Pm { patterns, matcher })
}

/// Construye un operador `@ipMatch` desde su patrón crudo: parte por **comas**,
/// recorta cada elemento y lo parsea como dirección o rango CIDR.
///
/// `ipnetwork` añade la máscara completa (`/32` para IPv4, `/128` para IPv6)
/// cuando el elemento no la trae, así que `192.168.1.100` se guarda como
/// `192.168.1.100/32`. La familia se respeta: una red IPv4 nunca casa una
/// dirección IPv6.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] si algún elemento, ya recortado, no es una
/// dirección ni un rango CIDR —incluido el caso del patrón vacío, que produce un
/// elemento vacío que no parsea—.
fn ip_match_from_pattern(collection: Collection, pattern: &str) -> Result<Operator, AppError> {
    let mut networks = Vec::new();
    for element in pattern.split(',') {
        let element = element.trim();
        let network = element.parse::<IpNetwork>().map_err(|error| {
            AppError::InvalidInput(format!(
                "el elemento «{element}» de «@ipMatch» en la condición «{}» no es una \
                 dirección ni un rango CIDR: {error}",
                collection.field_name()
            ))
        })?;
        networks.push(network);
    }
    Ok(Operator::IpMatch(networks))
}

/// Valida que el patrón de un operador que lo exige no sea vacío.
///
/// `@rx` y los operadores de cadena de Coraza —`@contains`, `@streq`,
/// `@beginsWith`, `@endsWith` y `@within`— exigen un patrón **no vacío**: un
/// patrón vacío no describe ninguna coincidencia y se rechaza con `400`. Es el
/// único punto donde se exige; `@unconditionalMatch` sigue el contrato inverso
/// —patrón vacío—. Para `@within` el llamante valida el patrón **canónico** (ya
/// recortado y unido por coma), no el crudo: un patrón de solo espacios se
/// canoniza a la cadena vacía y también se rechaza.
fn non_empty_string_pattern(
    collection: Collection,
    operator: &str,
    pattern: &str,
) -> Result<String, AppError> {
    if pattern.is_empty() {
        return Err(AppError::InvalidInput(format!(
            "el operador «{operator}» de la condición «{}» exige un patrón no vacío",
            collection.field_name()
        )));
    }
    Ok(pattern.to_string())
}

/// Reconstruye el operador de una fila de `rule_conditions` desde su nombre y su
/// patrón, o `None` si la fila es **irresoluble** —y en tal caso emite el
/// diagnóstico que nombra la causa antes de descartarla—.
///
/// Es el fallo seguro de la lectura frente al rollback a una imagen anterior,
/// que no conoce los operadores nuevos: la fila se descarta, no se aplica mal.
/// Se descarta cuando el nombre del operador es desconocido, cuando un operador
/// de cadena o `@rx` traen patrón **vacío**, cuando `@unconditionalMatch` trae
/// patrón **no** vacío, cuando `@rx` trae un patrón que no compila, cuando `@pm`
/// no deja ningún elemento tras partir por espacios o `@ipMatch` trae un
/// elemento que no parsea como dirección ni rango CIDR, y cuando la combinación
/// colección/operador es incoherente —`is_tor` con un operador distinto de
/// `@truthy`, `@truthy` fuera de `is_tor`, `@truthy` con clave o
/// transformaciones—. Todo descarte emite un `warn!` que nombra la causa.
#[must_use]
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn operator_from_row(
    rule_id: i32,
    collection: Collection,
    collection_name: &str,
    operator_name: &str,
    pattern: &str,
    has_key: bool,
    has_transformations: bool,
    store: &IpListStore,
) -> Option<Operator> {
    match (collection, operator_name) {
        (Collection::IsTor, "@truthy") => {
            if !pattern.is_empty() || has_key || has_transformations {
                warn!(
                    rule_id,
                    collection = %collection_name,
                    "condición descartada: «@truthy» exige patrón vacío, sin clave y sin \
                     transformaciones"
                );
                return None;
            }
            Some(Operator::Truthy)
        },
        (Collection::IsTor, other) => {
            warn!(
                rule_id,
                collection = %collection_name,
                operator = %other,
                "condición descartada: la colección «is_tor» exige el operador «@truthy»"
            );
            None
        },
        (_, "@truthy") => {
            warn!(
                rule_id,
                collection = %collection_name,
                "condición descartada: «@truthy» solo es válido para la colección «is_tor»"
            );
            None
        },
        (_, "@rx") => {
            // `@rx` exige patrón **no vacío**: un patrón vacío compila
            // (`Regex::new("")`) y casaría cualquier valor presente, así que una
            // fila con el patrón vacío es incoherente con su operador y se
            // descarta como las de cadena.
            if pattern.is_empty() {
                warn!(
                    rule_id,
                    collection = %collection_name,
                    operator = "@rx",
                    "condición descartada: el operador «@rx» exige un patrón no vacío"
                );
                return None;
            }
            let Ok(regex) = Regex::new(pattern) else {
                // El descarte va a `warn!`, como el resto: es la ruta de
                // diagnóstico del rollback (D5) y nombra el operador.
                warn!(
                    rule_id,
                    collection = %collection_name,
                    operator = "@rx",
                    "condición descartada: el patrón no compila"
                );
                return None;
            };
            Some(Operator::Rx(regex))
        },
        // Los operadores de cadena exigen patrón no vacío: una fila con el
        // patrón vacío (incoherente con el operador) se descarta.
        (_, "@contains" | "@streq" | "@beginsWith" | "@endsWith" | "@within") => {
            if pattern.is_empty() {
                warn!(
                    rule_id,
                    collection = %collection_name,
                    operator = %operator_name,
                    "condición descartada: el operador de cadena exige un patrón no vacío"
                );
                return None;
            }
            Some(match operator_name {
                "@contains" => Operator::Contains(pattern.to_string()),
                "@streq" => Operator::Streq(pattern.to_string()),
                "@beginsWith" => Operator::BeginsWith(pattern.to_string()),
                "@endsWith" => Operator::EndsWith(pattern.to_string()),
                // `@within` reconstruye su lista separando el patrón por coma.
                _ => Operator::Within(pattern.split(',').map(str::to_string).collect()),
            })
        },
        (_, "@unconditionalMatch") => {
            if !pattern.is_empty() {
                warn!(
                    rule_id,
                    collection = %collection_name,
                    "condición descartada: «@unconditionalMatch» exige patrón vacío"
                );
                return None;
            }
            Some(Operator::UnconditionalMatch)
        },
        // `@pm` y `@ipMatch` reconstruyen su operador con los **mismos**
        // constructores que la escritura: una fila cuyo patrón no deje ningún
        // elemento (`@pm`) o traiga un elemento irresoluble (`@ipMatch`) es
        // incoherente con su operador y se **descarta** con el diagnóstico que
        // nombra la causa (fallo seguro, D5).
        (_, "@pm") => match pm_from_pattern(collection, pattern) {
            Ok(operator) => Some(operator),
            Err(error) => {
                warn!(
                    rule_id,
                    collection = %collection_name,
                    operator = "@pm",
                    "condición descartada: {error}"
                );
                None
            },
        },
        (_, "@ipMatch") => match ip_match_from_pattern(collection, pattern) {
            Ok(operator) => Some(operator),
            Err(error) => {
                warn!(
                    rule_id,
                    collection = %collection_name,
                    operator = "@ipMatch",
                    "condición descartada: {error}"
                );
                None
            },
        },
        // ── F2c-3: comparadores numéricos ──
        (_, "@gt" | "@ge" | "@lt" | "@le" | "@eq") => {
            match numeric_operator_from_pattern(operator_name, pattern, collection) {
                Ok(operator) => Some(operator),
                Err(error) => {
                    warn!(
                        rule_id,
                        collection = %collection_name,
                        operator = %operator_name,
                        "condición descartada: {error}"
                    );
                    None
                },
            }
        },
        // ── F2c-3: validadores de formato ──
        (_, "@validateByteRange") => match validate_byte_range_from_pattern(collection, pattern) {
            Ok(operator) => Some(operator),
            Err(error) => {
                warn!(
                    rule_id,
                    collection = %collection_name,
                    operator = "@validateByteRange",
                    "condición descartada: {error}"
                );
                None
            },
        },
        (_, "@validateUrlEncoding") => {
            if !pattern.is_empty() {
                warn!(
                    rule_id,
                    collection = %collection_name,
                    operator = "@validateUrlEncoding",
                    "condición descartada: el operador «@validateUrlEncoding» exige patrón vacío"
                );
                return None;
            }
            Some(Operator::ValidateUrlEncoding)
        },
        (_, "@validateUtf8Encoding") => {
            if !pattern.is_empty() {
                warn!(
                    rule_id,
                    collection = %collection_name,
                    operator = "@validateUtf8Encoding",
                    "condición descartada: el operador «@validateUtf8Encoding» exige patrón vacío"
                );
                return None;
            }
            Some(Operator::ValidateUtf8Encoding)
        },
        (_, "@ipMatchF") => {
            // `@ipMatchF` exige un nombre de lista no vacío.
            let list_name = pattern.trim();
            if list_name.is_empty() {
                warn!(
                    rule_id,
                    collection = %collection_name,
                    operator = "@ipMatchF",
                    "condición descartada: el operador «@ipMatchF» exige un nombre de lista no vacío"
                );
                return None;
            }
            // D6: la lista puede no existir en la instantánea. En tal caso se
            // **conserva** la condición con el conjunto vacío (no casa) y emite
            // un `debug!` que nombra la lista ausente.
            store.get(list_name).map_or_else(
                || {
                    // La lista no existe: se conserva con conjunto vacío y emite diagnóstico.
                    debug!(
                        rule_id,
                        collection = %collection_name,
                        operator = "@ipMatchF",
                        list_name = %list_name,
                        "condición «@ipMatchF» referenciada una lista ausente en la instantánea; se conserva con conjunto vacío (no casará)"
                    );
                    Some(Operator::IpMatchF {
                        name: list_name.to_string(),
                        networks: Vec::new(),
                    })
                },
                |net_arc| {
                    // La lista existe: se construye el operador con las redes del store.
                    Some(Operator::IpMatchF {
                        name: list_name.to_string(),
                        networks: (*net_arc).clone(),
                    })
                },
            )
        },
        (_, other) => {
            warn!(
                rule_id,
                collection = %collection_name,
                operator = %other,
                "condición descartada: operador desconocido"
            );
            None
        },
    }
}

impl ConditionInput {
    /// Compila y valida una condición de la autoría avanzada.
    ///
    /// Convierte la forma serializable ([`ConditionInput`]) en la IR compilada
    /// ([`Condition`]) que el matcheo consume. Es el **único punto de
    /// validación** de una condición avanzada: lo invocan las tres vías de
    /// escritura —crear, editar e importar—, de modo que lo almacenado es
    /// siempre una condición bien formada.
    ///
    /// Reglas de validación:
    ///
    /// - la colección debe ser conocida ([`Collection::from_field_name`]);
    /// - la clave es obligatoria exactamente cuando la colección la exige
    ///   ([`Collection::requires_key`]) y no debe venir en caso contrario;
    /// - para las colecciones de texto el operador es ausente o uno de los nueve
    ///   admitidos: `@rx` —cuyo patrón debe compilar con [`Regex::new`]—, los
    ///   cuatro de cadena `@contains`, `@streq`, `@beginsWith` y `@endsWith`
    ///   —patrón **no vacío**, literal—, `@within` —patrón **no vacío**, lista
    ///   separada por comas—, `@unconditionalMatch` —patrón **vacío**—, `@pm`
    ///   —patrón **no vacío**, lista de patrones separados por espacios— o
    ///   `@ipMatch` —patrón cuyos elementos, separados por comas, parseen como
    ///   dirección o rango CIDR—;
    /// - `@truthy` **solo** es válido para `is_tor` —con patrón vacío, sin clave
    ///   y sin transformaciones—; `@truthy` fuera de `is_tor`, cualquier operador
    ///   sobre `is_tor` distinto de `@truthy` y cualquier nombre fuera del
    ///   vocabulario se rechazan;
    /// - el patrón de `is_tor`/`@truthy` es vacío;
    /// - las transformaciones deben resolverse con
    ///   [`TransformationPipeline::parse`];
    /// - para `request_headers` la clave se normaliza a minúsculas, igual que
    ///   la extracción guarda los nombres de cabecera.
    ///
    /// # Errors
    ///
    /// Devuelve [`AppError::InvalidInput`] —que la API traduce a
    /// `400 Bad Request`— si la condición incumple cualquiera de las reglas
    /// anteriores.
    pub fn compile(&self, store: &IpListStore) -> Result<Condition, AppError> {
        let Some(collection) = Collection::from_field_name(&self.collection) else {
            return Err(AppError::InvalidInput(format!(
                "colección desconocida: «{}»",
                self.collection
            )));
        };

        let key = if collection.requires_key() {
            match self.key.as_deref() {
                Some(key) if !key.is_empty() => Some(if collection == Collection::RequestHeaders {
                    key.to_ascii_lowercase()
                } else {
                    key.to_string()
                }),
                _ => {
                    return Err(AppError::InvalidInput(format!(
                        "la colección «{}» exige una clave no vacía",
                        collection.field_name()
                    )));
                },
            }
        } else {
            if self.key.is_some() {
                return Err(AppError::InvalidInput(format!(
                    "la colección «{}» no admite clave",
                    collection.field_name()
                )));
            }
            None
        };

        let operator = resolve_operator(
            collection,
            self.operator.as_deref(),
            &self.pattern,
            &self.transformations,
            store,
        )?;

        let pipeline = TransformationPipeline::parse(&self.transformations)
            .map_err(|error| AppError::InvalidInput(error.to_string()))?;

        Ok(Condition {
            collection,
            key,
            pipeline,
            operator,
        })
    }
}

/// Resuelve el operador de una condición desde su nombre y su patrón, aplicando
/// la **tabla de validación por operador y colección**.
///
/// Es el único punto donde se decide qué nombre de operador es válido para qué
/// colección y con qué forma de patrón:
///
/// - `@truthy` es el operador booleano y **solo** es válido para `is_tor`, que
///   exige patrón vacío, sin clave (ya validado por el llamante) y sin
///   transformaciones; cualquier operador sobre `is_tor` distinto de `@truthy`,
///   y `@truthy` fuera de `is_tor`, se rechazan;
/// - las colecciones de texto admiten ausente o `@rx` —patrón no vacío y
///   compilable—, los cuatro de cadena `@contains`, `@streq`, `@beginsWith` y
///   `@endsWith` —patrón **no vacío**, literal—, `@within` —patrón **no vacío**,
///   lista separada por comas—, `@unconditionalMatch` —patrón **vacío**—, `@pm`
///   —patrón no vacío que deje al menos un elemento tras partir por espacios— y
///   `@ipMatch` —patrón cuyos elementos, recortados, parseen como dirección o
///   rango CIDR—;
/// - cualquier nombre fuera del vocabulario se rechaza.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] —que la API traduce a `400 Bad Request`—
/// cuando la combinación de operador, colección y patrón no es válida.
/// Constructor de operador `@validateByteRange` desde patrón crudo."""
fn validate_byte_range_from_pattern(
    collection: Collection,
    pattern: &str,
) -> Result<Operator, AppError> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidInput(format!(
            "el operador «@validateByteRange» de la condición «{}» exige al menos un byte o rango",
            collection.field_name()
        )));
    }
    let mut ranges = Vec::new();
    for token in trimmed.split(',') {
        let token = token.trim();
        if token.is_empty() {
            return Err(AppError::InvalidInput(format!(
                "token vacío en «@validateByteRange» de la condición «{}»",
                collection.field_name()
            )));
        }
        let (min, max) = if let Some((min_str, max_str)) = token.split_once('-') {
            let min = min_str.trim().parse::<u8>().map_err(|_| {
                AppError::InvalidInput(format!(
                    "el valor «{min_str}» en el token «{token}» de «@validateByteRange» en la condición «{}» no es un byte válido (0-255)",
                    collection.field_name()
                ))
            })?;
            let max = max_str.trim().parse::<u8>().map_err(|_| {
                AppError::InvalidInput(format!(
                    "el valor «{max_str}» en el token «{token}» de «@validateByteRange» en la condición «{}» no es un byte válido (0-255)",
                    collection.field_name()
                ))
            })?;
            if min > max {
                return Err(AppError::InvalidInput(format!(
                    "el rango «{min}-{max}» en «@validateByteRange» de la condición «{}» tiene min > max",
                    collection.field_name()
                )));
            }
            (min, max)
        } else {
            let byte = token.parse::<u8>().map_err(|_| {
                AppError::InvalidInput(format!(
                    "el token «{token}» en «@validateByteRange» de la condición «{}» no es un byte válido (0-255) ni un rango min-max",
                    collection.field_name()
                ))
            })?;
            (byte, byte)
        };
        ranges.push((min, max));
    }
    Ok(Operator::ValidateByteRange(ranges))
}

/// Parseo estricto de un patrón entero para comparadores numéricos.
/// Espacios recortados, signo opcional, solo dígitos, sin overflow i64.
fn parse_comparator_pattern(
    collection: Collection,
    pattern: &str,
    operator_name: &str,
) -> Result<i64, AppError> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidInput(format!(
            "el operador «{operator_name}» de la condición «{}» exige un patrón entero",
            collection.field_name()
        )));
    }
    trimmed.parse::<i64>().map_err(|_| {
        AppError::InvalidInput(format!(
            "el patrón «{trimmed}» de «{operator_name}» en la condición «{}» no es un entero válido",
            collection.field_name()
        ))
    })
}

/// Mapea un nombre de operador numérico (@gt/@ge/@lt/@le/@eq) y un patrón
/// ya parseado a i64 al correspondiente `Operator`. Evita la duplicación de
/// la rama `match operator_name` entre `resolve_operator` y
/// `operator_from_row`.
fn numeric_operator_from_pattern(
    operator_name: &str,
    pattern: &str,
    collection: Collection,
) -> Result<Operator, AppError> {
    let value = parse_comparator_pattern(collection, pattern, operator_name)?;
    Ok(match operator_name {
        "@gt" => Operator::Gt(value),
        "@ge" => Operator::Ge(value),
        "@lt" => Operator::Lt(value),
        "@le" => Operator::Le(value),
        _ => Operator::Eq(value),
    })
}

#[allow(clippy::too_many_lines)]
fn resolve_operator(
    collection: Collection,
    operator: Option<&str>,
    pattern: &str,
    transformations: &str,
    store: &IpListStore,
) -> Result<Operator, AppError> {
    match (collection, operator) {
        (Collection::IsTor, None | Some("@truthy")) => {
            if !pattern.is_empty() {
                return Err(AppError::InvalidInput(
                    "la condición «is_tor» con «@truthy» no admite patrón".to_string(),
                ));
            }
            if !transformations.is_empty() {
                return Err(AppError::InvalidInput(
                    "la condición «is_tor» con «@truthy» no admite transformaciones".to_string(),
                ));
            }
            Ok(Operator::Truthy)
        },
        (Collection::IsTor, Some(other)) => Err(AppError::InvalidInput(format!(
            "la colección «is_tor» exige el operador «@truthy», no «{other}»"
        ))),
        (_, Some("@truthy")) => Err(AppError::InvalidInput(format!(
            "«@truthy» solo es válido para la colección «is_tor», no para «{}»",
            collection.field_name()
        ))),
        (_, None | Some("@rx")) => {
            // El patrón de `@rx` es **no vacío** por contrato (spec de `rules`):
            // `Regex::new("")` compila y casaría cualquier valor presente, un
            // `@unconditionalMatch` encubierto. Se exige antes de compilar.
            non_empty_string_pattern(collection, "@rx", pattern)?;
            let regex = Regex::new(pattern).map_err(|error| {
                AppError::InvalidInput(format!(
                    "el patrón de la condición «{}» no compila: {error}",
                    collection.field_name()
                ))
            })?;
            Ok(Operator::Rx(regex))
        },
        (_, Some("@contains")) => Ok(Operator::Contains(non_empty_string_pattern(
            collection,
            "@contains",
            pattern,
        )?)),
        (_, Some("@streq")) => Ok(Operator::Streq(non_empty_string_pattern(
            collection, "@streq", pattern,
        )?)),
        (_, Some("@beginsWith")) => Ok(Operator::BeginsWith(non_empty_string_pattern(
            collection,
            "@beginsWith",
            pattern,
        )?)),
        (_, Some("@endsWith")) => Ok(Operator::EndsWith(non_empty_string_pattern(
            collection,
            "@endsWith",
            pattern,
        )?)),
        (_, Some("@within")) => {
            let operator = Operator::Within(
                non_empty_string_pattern(collection, "@within", pattern)?
                    .split(',')
                    .map(str::to_string)
                    .collect(),
            );
            // El patrón **canónico** de `@within` recorta los espacios de cada
            // elemento: un patrón de solo espacios (`" "`, `"\t"`) se canoniza a
            // la cadena vacía y la lectura lo descartaría, dejando la regla sin
            // condiciones —neutral, casa toda petición—. Se valida, pues, el
            // **canónico** y no el crudo, para que el round-trip sea estable (D5).
            non_empty_string_pattern(collection, "@within", &operator.pattern())?;
            Ok(operator)
        },
        (_, Some("@unconditionalMatch")) => {
            if !pattern.is_empty() {
                return Err(AppError::InvalidInput(format!(
                    "el operador «@unconditionalMatch» de la condición «{}» no admite patrón",
                    collection.field_name()
                )));
            }
            Ok(Operator::UnconditionalMatch)
        },
        (_, Some("@pm")) => pm_from_pattern(collection, pattern),
        (_, Some("@ipMatch")) => ip_match_from_pattern(collection, pattern),
        // ── F2c-3: comparadores numéricos ──
        (_, Some("@gt")) => numeric_operator_from_pattern("@gt", pattern, collection),
        (_, Some("@ge")) => numeric_operator_from_pattern("@ge", pattern, collection),
        (_, Some("@lt")) => numeric_operator_from_pattern("@lt", pattern, collection),
        (_, Some("@le")) => numeric_operator_from_pattern("@le", pattern, collection),
        (_, Some("@eq")) => numeric_operator_from_pattern("@eq", pattern, collection),
        (_, Some("@validateByteRange")) => validate_byte_range_from_pattern(collection, pattern),
        (_, Some("@validateUrlEncoding")) => {
            if !pattern.is_empty() {
                return Err(AppError::InvalidInput(format!(
                    "el operador «@validateUrlEncoding» de la condición «{}» no admite patrón",
                    collection.field_name()
                )));
            }
            Ok(Operator::ValidateUrlEncoding)
        },
        (_, Some("@validateUtf8Encoding")) => {
            if !pattern.is_empty() {
                return Err(AppError::InvalidInput(format!(
                    "el operador «@validateUtf8Encoding» de la condición «{}» no admite patrón",
                    collection.field_name()
                )));
            }
            Ok(Operator::ValidateUtf8Encoding)
        },
        (_, Some("@ipMatchF")) => {
            // `@ipMatchF` exige un nombre de lista no vacío.
            let list_name = pattern.trim();
            if list_name.is_empty() {
                return Err(AppError::InvalidInput(format!(
                    "el operador «@ipMatchF» de la condición «{}» exige un nombre de lista no vacío",
                    collection.field_name()
                )));
            }
            // D6: la lista puede no existir en la instantánea. En tal caso se
            // **conserva** la condición con el conjunto vacío (no casa) y emite
            // un `debug!` que nombra la lista ausente.
            store.get(list_name).map_or_else(
                || {
                    // La lista no existe: se conserva con conjunto vacío y emite diagnóstico.
                    debug!(
                        collection = %collection.field_name(),
                        operator = "@ipMatchF",
                        list_name = %list_name,
                        "condición «@ipMatchF» referenciada una lista ausente en la instantánea; se conserva con conjunto vacío (no casará)"
                    );
                    Ok(Operator::IpMatchF {
                        name: list_name.to_string(),
                        networks: Vec::new(),
                    })
                },
                |net_arc| {
                    // La lista existe: se construye el operador con las redes del store.
                    Ok(Operator::IpMatchF {
                        name: list_name.to_string(),
                        networks: (*net_arc).clone(),
                    })
                },
            )
        },
        (_, Some(other)) => Err(AppError::InvalidInput(format!(
            "operador no admitido: «{other}»"
        ))),
    }
}

/// Compila la lista opcional de condiciones de la autoría avanzada.
///
/// Devuelve `None` cuando la lista está ausente o es nula —modo simple: la
/// proyección se hará desde los 14 campos al escribir— y la lista compilada
/// cuando viene. Un fallo en cualquier condición aborta la compilación entera:
/// la regla no se almacena a medias.
///
/// # Errors
///
/// Propaga el [`AppError::InvalidInput`] de la primera condición que no compile.
pub fn compile_conditions(
    conditions: Option<&[ConditionInput]>,
    store: &IpListStore,
) -> Result<Option<Vec<Condition>>, AppError> {
    conditions
        .map(|list| list.iter().map(|c| c.compile(store)).collect())
        .transpose()
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct UpdateRule {
    pub id: i32,
    pub name: String,
    pub description: String,
    pub weight: i32,
    pub mode: String,
    pub pipeline: String,
    /// La especificación `t:` de transformaciones de la regla. Ausente es la
    /// pipeline vacía: el `#[serde(default)]` mantiene compatibles los `PATCH`
    /// que no la envían (el valor por defecto de la columna es la cadena vacía).
    #[serde(default)]
    pub transformations: String,
    pub allow: bool,
    pub is_tor: Option<bool>,
    pub ip_address: Option<String>,
    pub protocol: Option<String>,
    pub fqdn: Option<String>,
    pub path: Option<String>,
    pub query: Option<String>,
    pub city_name: Option<String>,
    pub country_name: Option<String>,
    pub country_code: Option<String>,
    pub user_agent: Option<String>,
    pub method: Option<String>,
    pub referer: Option<String>,
    pub content_type: Option<String>,
    pub accept_language: Option<String>,
    pub x_request_id: Option<String>,
    pub rate_limit_profile_id: Option<i32>,
    pub active: bool,
    /// Lista ordenada de condiciones de la autoría avanzada. Mismo contrato que
    /// en [`NewRule`]: ausente o nula = modo simple; presente = modo avanzado.
    /// Este campo se valida y se persiste en la tabla `rule_conditions` cuando
    /// está presente.
    #[serde(default)]
    pub conditions: Option<Vec<ConditionInput>>,
}

/// Nombre del pipeline del WAF: `first match wins` por `weight ASC`, que es el
/// único sitio donde el peso decide.
pub const WAF_PIPELINE: &str = "waf";

/// Nombre del pipeline cuyas reglas no se ordenan: itera **todas** las que casan.
pub const JAIL_PIPELINE: &str = "jail";

/// Comprueba que el pipeline sea uno de los admitidos: `waf` o `jail`.
///
/// La comparación es **exacta y sensible a mayúsculas**, igual que la del resto
/// del sistema (`shuul.rs` salta las reglas `jail`, `report.rs` salta las `waf`):
/// aceptar `JAIL` como sinónimo de `jail` sería admitir un valor que ninguna de
/// esas dos comparaciones reconoce, de modo que la regla participaría de un
/// pipeline —o de ninguno— sin que se le apliquen sus invariantes, señaladamente
/// la del peso 0.
///
/// Es el **único punto de validación** del pipeline; lo invocan las tres vías de
/// escritura del cliente —creación ([`Rule::create`]), edición ([`Rule::update`])
/// e importación ([`crate::http::rule::import_handler`])—.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] —que la API traduce a `400 Bad Request`—
/// si el pipeline no es exactamente `waf` o `jail`.
pub fn validate_pipeline(pipeline: &str) -> Result<(), AppError> {
    if pipeline == WAF_PIPELINE || pipeline == JAIL_PIPELINE {
        return Ok(());
    }
    Err(AppError::InvalidInput(format!(
        "pipeline no admitido: «{pipeline}»; se admiten «{WAF_PIPELINE}» y «{JAIL_PIPELINE}»"
    )))
}

/// La especificación canónica con la que se almacena una regla.
///
/// Es el **único punto de validación y de canonización** de la especificación de
/// transformaciones; lo invocan las tres vías de escritura del cliente —creación
/// ([`Rule::create`]), edición ([`Rule::update`]) e importación
/// ([`crate::http::rule::import_handler`])—, de modo que lo almacenado es siempre
/// una especificación canónica: el marcador `none` deja de aparecer y la regla
/// declara la pipeline que de verdad se aplica.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] —que la API traduce a `400 Bad Request`—
/// si la especificación contiene un token que no se reconoce. El mensaje nombra
/// el token y lista los válidos.
pub fn normalized_transformations(spec: &str) -> Result<String, AppError> {
    TransformationPipeline::parse(spec)
        .map(|pipeline| pipeline.spec().to_string())
        .map_err(|error| AppError::InvalidInput(error.to_string()))
}

/// Peso con el que se almacena una regla, en función de su pipeline.
///
/// El pipeline de Jail evalúa **todas** las reglas que casan, sin `break`: su orden
/// —y por tanto su peso— no decide nada, así que una regla de Jail se almacena
/// **siempre** con peso 0. El del WAF es `first match wins` por `weight ASC`, que es
/// el único sitio donde el número decide, y ahí se conserva el peso pedido.
///
/// Es el **único punto de coerción** del peso; lo invocan las tres vías de escritura
/// del cliente —creación ([`Rule::create`]), edición ([`Rule::update`]) e importación
/// ([`crate::http::rule::import_handler`])—, de modo que la API nunca confía en el
/// peso que trae la petición.
#[must_use]
pub fn normalized_weight(pipeline: &str, weight: i32) -> i32 {
    if pipeline == JAIL_PIPELINE { 0 } else { weight }
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
pub struct ReadRuleParams {
    pub id: Option<i32>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub mode: Option<String>,
    pub pipeline: Option<String>,
    pub weight: Option<i32>,
    pub allow: Option<bool>,
    pub ip_address: Option<String>,
    pub protocol: Option<String>,
    pub fqdn: Option<String>,
    pub path: Option<String>,
    pub query: Option<String>,
    pub city_name: Option<String>,
    pub country_name: Option<String>,
    pub country_code: Option<String>,
    pub rate_limit_profile_name: Option<String>,
    pub active: Option<bool>,
    pub page: Option<u32>,
    pub limit: Option<u32>,
    pub sort_by: Option<String>,
    pub asc: Option<bool>,
}

impl From<Rule> for CacheRule {
    fn from(val: Rule) -> Self {
        Self::from_rule(&val)
    }
}

impl Rule {
    /// Reemplaza el conjunto persistido de condiciones de `rule`.
    ///
    /// Si `conditions` es `Some(lista)`, persiste **esa** lista —el conjunto de la
    /// autoría avanzada, en su orden—; si es `None`, proyecta los 14 campos de la
    /// regla con [`condition::project`] —el modo simple—. En ambos casos **borra**
    /// las filas previas de la regla antes de insertar una fila por condición, con
    /// `position` = índice en el vector (contigua 0-based). El reemplazo, no el
    /// apéndice, es lo que hace que editar una regla deje exactamente el conjunto
    /// de la nueva versión.
    ///
    /// Escribe sobre `conn`, que puede ser un `&mut SqliteConnection` de pool o el
    /// de una transacción: la escritura de la fila de `rules` y la de sus
    /// condiciones comparten transacción en las tres vías de escritura.
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si el `DELETE` o algún `INSERT` fallan,
    /// y `AppError::Other` si el índice de una condición no cabe en el `position`
    /// `INTEGER` («demasiadas condiciones»).
    async fn write_conditions(
        conn: &mut SqliteConnection,
        rule: &Self,
        conditions: Option<&[Condition]>,
    ) -> Result<(), AppError> {
        // Las tres vías de escritura (creación, edición e importación) normalizan
        // la especificación de transformaciones **antes** de llegar aquí, así que
        // hoy este `unwrap_or_default` no degrada nada en la práctica. Es, no
        // obstante, una asimetría latente frente a `read_all_active`, que
        // **excluye** la regla cuando la especificación no se puede leer; si ese
        // contrato de entrada cambiara, esta escritura persistiría en silencio una
        // pipeline distinta de la que la carga usaría.
        let pipeline = TransformationPipeline::parse(&rule.transformations).unwrap_or_default();
        // El préstamo de la proyección necesita un dueño local; el conjunto
        // explícito de la autoría avanzada se usa tal cual.
        let mut projected = Vec::new();
        let conditions: &[Condition] = conditions.map_or_else(
            || {
                projected = condition::project(rule, &pipeline);
                projected.as_slice()
            },
            |list| list,
        );

        query("DELETE FROM rule_conditions WHERE rule_id = ?")
            .bind(rule.id)
            .execute(&mut *conn)
            .await?;

        for (index, condition) in conditions.iter().enumerate() {
            let position = i32::try_from(index)
                .map_err(|error| AppError::Other(format!("demasiadas condiciones: {error}")))?;
            // El patrón canónico lo sirve el propio operador
            // ([`Operator::pattern`]): `@within` se persiste ya canonizado.
            let pattern = condition.operator.pattern();
            query(
                "INSERT INTO rule_conditions
                    (rule_id, position, collection, key, transformations, operator, pattern, negate)
                 VALUES (?, ?, ?, ?, ?, ?, ?, 0)",
            )
            .bind(rule.id)
            .bind(position)
            .bind(condition.collection.field_name())
            .bind(condition.key.as_deref())
            .bind(condition.pipeline.spec())
            .bind(condition.operator.name())
            .bind(pattern)
            .execute(&mut *conn)
            .await?;
        }

        Ok(())
    }

    /// Reemplaza las condiciones persistidas de la regla `rule_id`, leyendo su
    /// fila actual.
    ///
    /// Es la vía de la importación, que tras el UPSERT solo conoce el `id`: relee
    /// la fila y delega en [`Rule::write_conditions`]. Si `conditions` es `None`,
    /// proyecta desde los 14 campos releídos; si viene la lista compilada, la
    /// persiste tal cual. La creación y la edición, que ya tienen la fila en
    /// memoria, llaman directamente a `write_conditions`.
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si la lectura o la escritura fallan.
    pub(crate) async fn replace_conditions_for_id(
        conn: &mut SqliteConnection,
        rule_id: i32,
        conditions: Option<&[Condition]>,
    ) -> Result<(), AppError> {
        let row = query("SELECT * FROM rules WHERE id = ?")
            .bind(rule_id)
            .fetch_one(&mut *conn)
            .await?;
        let rule = Self::from_row(&row);
        Self::write_conditions(conn, &rule, conditions).await
    }

    /// Parsea una fila de `rule_conditions` en una [`Condition`], o `None` si la
    /// fila debe descartarse (colección desconocida, operador incoherente con su
    /// colección, patrón no compilable, especificación de transformaciones no
    /// legible o clave ausente en una colección que la exige).
    ///
    /// La columna `operator` reconstruye el operador de una colección de texto
    /// —`@rx`, los cuatro de cadena `@contains`/`@streq`/`@beginsWith`/`@endsWith`,
    /// `@within`, `@unconditionalMatch`, `@pm` y `@ipMatch`— o `@truthy` (solo
    /// para `is_tor`). Una fila irresoluble se **descarta** con un diagnóstico que
    /// la nombra, en vez de aplicarse mal: es el fallo seguro frente al rollback a
    /// una imagen anterior, que no conoce los operadores —ni `@truthy` ni los
    /// seis de cadena ni `@pm`/`@ipMatch`—. Se descarta cuando el operador es
    /// desconocido, cuando un operador de cadena trae patrón **vacío**, cuando
    /// `@unconditionalMatch` trae patrón **no** vacío, cuando `@rx` trae un patrón
    /// que no compila, cuando `@pm` no deja ningún elemento o `@ipMatch` trae un
    /// elemento que no parsea, o cuando la combinación colección/operador es
    /// incoherente —`@truthy` en una colección de texto, `is_tor` con operador
    /// distinto de `@truthy`, o `@truthy` con patrón, clave o
    /// transformaciones—.
    ///
    /// Es el criterio compartido por [`Rule::read_conditions`] y
    /// [`Rule::read_conditions_batch`]: una fila irresoluble se descarta con un
    /// `warn!`/`debug!` que la nombra en vez de tumbar la carga. Reutilizarlo
    /// evita que los dos caminos de lectura diverjan.
    fn condition_from_row(rule_id: i32, row: &SqliteRow, store: &IpListStore) -> Option<Condition> {
        let collection_name: String = row.get("collection");
        let Some(collection) = Collection::from_field_name(&collection_name) else {
            debug!(
                rule_id,
                collection = %collection_name,
                "condición descartada: colección desconocida"
            );
            return None;
        };
        let operator_name: String = row.get("operator");
        let pattern: String = row.get("pattern");
        let transformations: String = row.get("transformations");
        let key: Option<String> = row.try_get("key").ok().flatten();

        let operator = operator_from_row(
            rule_id,
            collection,
            &collection_name,
            &operator_name,
            &pattern,
            key.is_some(),
            !transformations.is_empty(),
            store,
        )?;

        let pipeline = match TransformationPipeline::parse(&transformations) {
            Ok(pipeline) => pipeline,
            Err(error) => {
                warn!(
                    rule_id,
                    collection = %collection_name,
                    "condición descartada: la especificación de transformaciones no se puede leer: {error}"
                );
                return None;
            },
        };
        if collection.requires_key() && key.is_none() {
            warn!(
                rule_id,
                collection = %collection_name,
                "condición descartada: la colección exige clave y la fila no la trae"
            );
            return None;
        }
        Some(Condition {
            collection,
            key,
            pipeline,
            operator,
        })
    }

    /// Lee el conjunto ordenado de condiciones de `rule_id` desde
    /// `rule_conditions`, ordenado por `position ASC`.
    ///
    /// Es la inversa de [`Rule::write_conditions`]: parsea `collection` con
    /// [`Collection::from_field_name`], compila el `pattern` con `Regex::new` y
    /// parsea la `transformations` de la fila. Una fila con una colección
    /// desconocida, con un patrón que no compila, con una especificación de
    /// transformaciones no legible o con una clave ausente en una colección que
    /// la exige se **descarta** —con un `warn!` que la nombra— en vez de tumbar
    /// la carga: es el mismo criterio con el que [`condition::project`] no
    /// proyecta un patrón no compilable.
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si la consulta falla. Una fila
    /// descartada no es un error.
    pub(crate) async fn read_conditions(
        pool: &SqlitePool,
        rule_id: i32,
        store: &IpListStore,
    ) -> Result<Vec<Condition>, Error> {
        let sql = "SELECT collection, key, transformations, operator, pattern
                   FROM rule_conditions WHERE rule_id = ? ORDER BY position ASC";
        let rows = query(sql).bind(rule_id).fetch_all(pool).await?;

        Ok(rows
            .iter()
            .filter_map(|row| Self::condition_from_row(rule_id, row, store))
            .collect())
    }

    /// Lee en **una sola consulta** las condiciones de todas las reglas de
    /// `rule_ids`, agrupadas por `rule_id` y ordenadas por `position ASC`.
    ///
    /// Es la vía del listado y la exportación: cargar las condiciones de cada
    /// regla con una consulta por regla sería un N+1. Una lista vacía devuelve un
    /// mapa vacío sin tocar la base de datos. El criterio de descarte de filas es
    /// el mismo que el de [`Rule::read_conditions`].
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si la consulta falla. Una fila
    /// descartada no es un error.
    pub(crate) async fn read_conditions_batch(
        pool: &SqlitePool,
        rule_ids: &[i32],
        store: &IpListStore,
    ) -> Result<BTreeMap<i32, Vec<Condition>>, Error> {
        let mut grouped: BTreeMap<i32, Vec<Condition>> = BTreeMap::new();
        if rule_ids.is_empty() {
            return Ok(grouped);
        }

        // Los placeholders son dinámicos: una sola consulta con un `IN` del tamaño
        // del lote, nunca una consulta por regla.
        let placeholders = vec!["?"; rule_ids.len()].join(", ");
        let sql = format!(
            "SELECT rule_id, collection, key, transformations, operator, pattern
             FROM rule_conditions WHERE rule_id IN ({placeholders})
             ORDER BY rule_id, position ASC"
        );
        let mut query = query(&sql);
        for rule_id in rule_ids {
            query = query.bind(rule_id);
        }
        let rows = query.fetch_all(pool).await?;

        for row in &rows {
            let rule_id: i32 = row.get("rule_id");
            if let Some(condition) = Self::condition_from_row(rule_id, row, store) {
                grouped.entry(rule_id).or_default().push(condition);
            }
        }

        Ok(grouped)
    }

    fn from_row(row: &SqliteRow) -> Self {
        Self {
            id: row.get("id"),
            name: row.get("name"),
            description: row.get("description"),
            weight: row.get("weight"),
            mode: row.get("mode"),
            pipeline: row.get("pipeline"),
            transformations: row.get("transformations"),
            allow: row.get("allow"),
            is_tor: row.get("is_tor"),
            ip_address: row.get("ip_address"),
            protocol: row.get("protocol"),
            fqdn: row.get("fqdn"),
            path: row.get("path"),
            query: row.get("query"),
            city_name: row.get("city_name"),
            country_name: row.get("country_name"),
            country_code: row.get("country_code"),
            user_agent: row.get("user_agent"),
            method: row.get("method"),
            referer: row.get("referer"),
            content_type: row.get("content_type"),
            accept_language: row.get("accept_language"),
            x_request_id: row.get("x_request_id"),
            rate_limit_profile_id: row.try_get("rate_limit_profile_id").ok().flatten(),
            rate_limit_profile_name: row.try_get("rate_limit_profile_name").ok().flatten(),
            active: row.get("active"),
            created_at: row.get("created_at"),
            updated_at: row.get("updated_at"),
        }
    }

    /// Creates a new rule in the database.
    ///
    /// El pipeline pasa por [`validate_pipeline`] —solo `waf` o `jail`— y el peso
    /// por [`normalized_weight`]: una regla de Jail se almacena siempre con peso 0,
    /// traiga lo que traiga la petición. La especificación de transformaciones pasa
    /// por [`normalized_transformations`], que la canoniza al escribirla: el
    /// marcador `none` no llega a la base de datos y la regla declara la pipeline
    /// que de verdad se aplica.
    ///
    /// # Errors
    ///
    /// Devuelve [`AppError::InvalidInput`] si el pipeline no es un pipeline
    /// admitido o si la especificación de transformaciones contiene un token que no
    /// se reconoce, y un error de base de datos si la consulta falla.
    pub async fn create(
        pool: &SqlitePool,
        rule: NewRule,
        store: &IpListStore,
    ) -> Result<Self, AppError> {
        let sql =
            "INSERT INTO rules (name, description, weight, mode, pipeline, transformations, allow,
            is_tor, ip_address, protocol, fqdn, path, query, city_name, country_name,
            country_code, user_agent, method, referer, content_type,
            accept_language, x_request_id, rate_limit_profile_id,
            active, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?,
            ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
            ?, ?, ?, ?, ?, ?, ?) RETURNING *";
        let now = Utc::now();
        let pipeline = rule.pipeline.unwrap_or_else(|| WAF_PIPELINE.to_string());
        validate_pipeline(&pipeline)?;
        let transformations =
            normalized_transformations(rule.transformations.as_deref().unwrap_or_default())?;
        let weight = normalized_weight(&pipeline, rule.weight.unwrap_or(100));
        // Las condiciones se compilan y validan **antes** de abrir la transacción y
        // de insertar la fila: una regla con una condición inválida no debe
        // almacenarse (ni su fila ni sus condiciones). `None` significa modo simple.
        let compiled = compile_conditions(rule.conditions.as_deref(), store)?;
        // La fila de `rules` y sus condiciones se escriben en la MISMA
        // transacción: una regla nunca queda almacenada sin el conjunto que
        // describe su matcheo.
        let mut tx = pool.begin().await?;
        let created = query(sql)
            .bind(&rule.name)
            .bind(rule.description.unwrap_or_default())
            .bind(weight)
            .bind(rule.mode.unwrap_or_else(|| "log_only".to_string()))
            .bind(pipeline)
            .bind(transformations)
            .bind(rule.allow.unwrap_or(true))
            .bind(rule.is_tor.unwrap_or(false))
            .bind(rule.ip_address)
            .bind(rule.protocol)
            .bind(rule.fqdn)
            .bind(rule.path)
            .bind(rule.query)
            .bind(rule.city_name)
            .bind(rule.country_name)
            .bind(rule.country_code)
            .bind(rule.user_agent)
            .bind(rule.method)
            .bind(rule.referer)
            .bind(rule.content_type)
            .bind(rule.accept_language)
            .bind(rule.x_request_id)
            .bind(rule.rate_limit_profile_id)
            .bind(rule.active.unwrap_or(true))
            .bind(now)
            .bind(now)
            .map(|row| Self::from_row(&row))
            .fetch_one(&mut *tx)
            .await?;
        Self::write_conditions(&mut tx, &created, compiled.as_deref()).await?;
        tx.commit().await?;
        Ok(created)
    }

    /// Reads rule info (total or active count).
    ///
    /// # Errors
    ///
    /// Returns an error if the database query fails.
    pub async fn read_info(pool: &SqlitePool, info: &str) -> Result<i64, Error> {
        let sql = if info == "total" {
            "SELECT count(*) FROM rules"
        } else if info == "active" {
            "SELECT count(*) FROM rules WHERE active = 1"
        } else {
            return Err(Error::RowNotFound);
        };
        query(sql)
            .map(|row: SqliteRow| row.get(0))
            .fetch_one(pool)
            .await
    }

    /// Reads all rule info counts.
    ///
    /// # Errors
    ///
    /// Returns an error if the database query fails.
    pub async fn read_info_all(pool: &SqlitePool) -> Result<RuleInfoCounts, Error> {
        let sql = "SELECT
            (SELECT count(*) FROM rules) as total,
            (SELECT count(*) FROM rules WHERE active = 1) as active";
        query(sql)
            .map(|row: SqliteRow| RuleInfoCounts {
                total: row.get("total"),
                active: row.get("active"),
            })
            .fetch_one(pool)
            .await
    }

    /// Updates an existing rule.
    ///
    /// El pipeline pasa por [`validate_pipeline`] —solo `waf` o `jail`— y el peso
    /// por [`normalized_weight`]: una regla de Jail sigue almacenada con peso 0
    /// aunque la petición envíe otro valor. La especificación de transformaciones
    /// pasa por [`normalized_transformations`], que la canoniza al escribirla: el
    /// marcador `none` no llega a la base de datos y la regla declara la pipeline
    /// que de verdad se aplica.
    ///
    /// # Errors
    ///
    /// Devuelve [`AppError::InvalidInput`] si el pipeline no es un pipeline
    /// admitido o si la especificación de transformaciones contiene un token que no
    /// se reconoce, y un error de base de datos si la consulta falla.
    pub async fn update(
        pool: &SqlitePool,
        mut rule: UpdateRule,
        store: &IpListStore,
    ) -> Result<Self, AppError> {
        let sql = "UPDATE rules SET
                name = ?,
                description = ?,
                weight = ?,
                mode = ?,
                pipeline = ?,
                transformations = ?,
                allow = ?,
                is_tor = ?,
                ip_address = ?,
                protocol = ?,
                fqdn = ?,
                path = ?,
                query = ?,
                city_name = ?,
                country_name = ?,
                country_code = ?,
                user_agent = ?,
                method = ?,
                referer = ?,
                content_type = ?,
                accept_language = ?,
                x_request_id = ?,
                rate_limit_profile_id = ?,
                active = ?,
                updated_at = ?
            WHERE id = ?
            RETURNING *";
        let now = Utc::now();
        let pipeline = rule.pipeline;
        validate_pipeline(&pipeline)?;
        let transformations = normalized_transformations(&rule.transformations)?;
        let weight = normalized_weight(&pipeline, rule.weight);
        // Se compilan y validan **antes** del `UPDATE`: una edición con una
        // condición inválida no debe modificar la fila ni su conjunto. El `take`
        // evita el movimiento parcial del resto de campos de `rule`.
        let compiled = compile_conditions(rule.conditions.take().as_deref(), store)?;
        // El `UPDATE` de la fila y el **reemplazo** de su conjunto de condiciones
        // comparten transacción: editar una regla deja la tabla de condiciones
        // con exactamente el conjunto de la nueva versión.
        let mut tx = pool.begin().await?;
        let updated = query(sql)
            .bind(&rule.name)
            .bind(&rule.description)
            .bind(weight)
            .bind(&rule.mode)
            .bind(pipeline)
            .bind(transformations)
            .bind(rule.allow)
            .bind(rule.is_tor)
            .bind(rule.ip_address)
            .bind(rule.protocol)
            .bind(rule.fqdn)
            .bind(rule.path)
            .bind(rule.query)
            .bind(rule.city_name)
            .bind(rule.country_name)
            .bind(rule.country_code)
            .bind(rule.user_agent)
            .bind(rule.method)
            .bind(rule.referer)
            .bind(rule.content_type)
            .bind(rule.accept_language)
            .bind(rule.x_request_id)
            .bind(rule.rate_limit_profile_id)
            .bind(rule.active)
            .bind(now)
            .bind(rule.id)
            .map(|row| Self::from_row(&row))
            .fetch_one(&mut *tx)
            .await?;
        Self::write_conditions(&mut tx, &updated, compiled.as_deref()).await?;
        tx.commit().await?;
        Ok(updated)
    }

    /// Counts rules with the given filters.
    ///
    /// # Errors
    ///
    /// Returns an error if the database query fails.
    #[allow(clippy::cast_possible_wrap)]
    pub async fn count_paged(pool: &SqlitePool, params: &ReadRuleParams) -> Result<i64, Error> {
        let like_filters = vec![
            ("ip_address", &params.ip_address),
            ("protocol", &params.protocol),
            ("fqdn", &params.fqdn),
            ("path", &params.path),
            ("query", &params.query),
            ("city_name", &params.city_name),
            ("country_name", &params.country_name),
            ("country_code", &params.country_code),
            ("name", &params.name),
            ("description", &params.description),
            ("mode", &params.mode),
        ];
        let active_like_filters: Vec<(&str, String)> = like_filters
            .into_iter()
            .filter_map(|(col, val)| val.as_ref().map(|v| (col, v.clone())))
            .collect();
        let mut sql = "SELECT COUNT(*) total FROM rules LEFT JOIN rate_limit_profiles ON rules.rate_limit_profile_id = rate_limit_profiles.id WHERE 1=1".to_string();
        for (col, _) in &active_like_filters {
            let _ = write!(sql, " AND {col} LIKE ?");
        }
        // Boolean exact-match filters
        if params.allow.is_some() {
            sql.push_str(" AND allow = ?");
        }
        if params.pipeline.is_some() {
            sql.push_str(" AND pipeline = ?");
        }
        if params.active.is_some() {
            sql.push_str(" AND active = ?");
        }
        // Integer exact-match filter
        if params.weight.is_some() {
            sql.push_str(" AND weight = ?");
        }
        // Joined table filter (rate_limit_profile_name)
        if params.rate_limit_profile_name.is_some() {
            sql.push_str(" AND rate_limit_profiles.name LIKE ?");
        }
        let mut query = query(&sql);
        for (_, value) in active_like_filters {
            query = query.bind(value);
        }
        if let Some(val) = params.allow {
            query = query.bind(val);
        }
        if let Some(ref val) = params.pipeline {
            query = query.bind(val);
        }
        if let Some(val) = params.active {
            query = query.bind(val);
        }
        if let Some(val) = params.weight {
            query = query.bind(val);
        }
        if let Some(ref val) = params.rate_limit_profile_name {
            query = query.bind(val);
        }
        query
            .map(|row: SqliteRow| {
                let count: i64 = row.get("total");
                count
            })
            .fetch_one(pool)
            .await
    }

    /// Reads rules with pagination and filters.
    ///
    /// # Errors
    ///
    /// Returns an error if the database query fails.
    #[allow(clippy::cast_possible_wrap)]
    pub async fn read_paged(
        pool: &SqlitePool,
        params: &ReadRuleParams,
    ) -> Result<Vec<Self>, Error> {
        let like_filters = vec![
            ("ip_address", &params.ip_address),
            ("protocol", &params.protocol),
            ("fqdn", &params.fqdn),
            ("path", &params.path),
            ("query", &params.query),
            ("city_name", &params.city_name),
            ("country_name", &params.country_name),
            ("country_code", &params.country_code),
            ("name", &params.name),
            ("description", &params.description),
            ("mode", &params.mode),
        ];
        let active_like_filters: Vec<(&str, String)> = like_filters
            .into_iter()
            .filter_map(|(col, val)| val.as_ref().map(|v| (col, v.clone())))
            .collect();
        let mut sql = "SELECT rules.*, rate_limit_profiles.name as rate_limit_profile_name FROM rules LEFT JOIN rate_limit_profiles ON rules.rate_limit_profile_id = rate_limit_profiles.id WHERE 1=1".to_string();
        for (col, _) in &active_like_filters {
            let _ = write!(sql, " AND {col} LIKE ?");
        }
        // Boolean exact-match filters
        if params.allow.is_some() {
            sql.push_str(" AND allow = ?");
        }
        if params.pipeline.is_some() {
            sql.push_str(" AND pipeline = ?");
        }
        if params.active.is_some() {
            sql.push_str(" AND active = ?");
        }
        // Integer exact-match filter
        if params.weight.is_some() {
            sql.push_str(" AND weight = ?");
        }
        // Joined table filter (rate_limit_profile_name)
        if let Some(ref _val) = params.rate_limit_profile_name {
            sql.push_str(" AND rate_limit_profiles.name LIKE ?");
        }
        let sort_by = params.sort_by.as_deref().unwrap_or("id");
        if [
            "id",
            "name",
            "description",
            "mode",
            "pipeline",
            "weight",
            "allow",
            "active",
            "ip_address",
            "protocol",
            "fqdn",
            "path",
            "city_name",
            "country_name",
            "country_code",
            "rate_limit_profile_name",
        ]
        .contains(&sort_by)
        {
            // El criterio pedido SHALL desempatar de forma determinista: sin desempate
            // SQLite puede devolver las filas empatadas en cualquier orden y, al paginar
            // con `LIMIT ? OFFSET ?`, una misma fila se repite en una página y desaparece
            // de la siguiente. La columna va cualificada (`rules.id`) porque la consulta
            // lleva el JOIN de `rate_limit_profiles`, que también tiene `id`.
            let direction = if params.asc.unwrap_or(true) {
                "ASC"
            } else {
                "DESC"
            };
            let _ = write!(sql, " ORDER BY {sort_by} {direction}, rules.id ASC");
        }
        sql.push_str(" LIMIT ? OFFSET ?");
        let mut query = query(&sql);
        for (_, value) in active_like_filters {
            query = query.bind(value);
        }
        if let Some(val) = params.allow {
            query = query.bind(val);
        }
        if let Some(ref val) = params.pipeline {
            query = query.bind(val);
        }
        if let Some(val) = params.active {
            query = query.bind(val);
        }
        if let Some(val) = params.weight {
            query = query.bind(val);
        }
        if let Some(ref val) = params.rate_limit_profile_name {
            query = query.bind(val);
        }
        let limit = params.limit.unwrap_or(DEFAULT_LIMIT) as i32;
        let page = params.page.unwrap_or(DEFAULT_PAGE).max(1);
        let offset = ((page - 1) as i32) * limit;
        query
            .bind(limit)
            .bind(offset)
            .map(|row| Self::from_row(&row))
            .fetch_all(pool)
            .await
    }

    /// Reads all rules.
    ///
    /// # Errors
    ///
    /// Returns an error if the database query fails.
    pub async fn read_all(pool: &SqlitePool) -> Result<Vec<Self>, Error> {
        let sql = "SELECT rules.*, rate_limit_profiles.name as rate_limit_profile_name FROM rules LEFT JOIN rate_limit_profiles ON rules.rate_limit_profile_id = rate_limit_profiles.id ORDER BY weight ASC";
        query(sql)
            .map(|row| Self::from_row(&row))
            .fetch_all(pool)
            .await
    }

    /// Reads a rule by ID.
    ///
    /// # Errors
    ///
    /// Returns an error if the database query fails.
    pub async fn read(pool: &SqlitePool, id: i32) -> Result<Self, Error> {
        let sql = "SELECT rules.*, rate_limit_profiles.name as rate_limit_profile_name FROM rules LEFT JOIN rate_limit_profiles ON rules.rate_limit_profile_id = rate_limit_profiles.id WHERE rules.id = ?";
        query(sql)
            .bind(id)
            .map(|row| Self::from_row(&row))
            .fetch_one(pool)
            .await
    }

    /// Deletes a rule by ID.
    ///
    /// # Errors
    ///
    /// Returns an error if the database query fails.
    pub async fn delete(pool: &SqlitePool, id: i32) -> Result<Self, Error> {
        let sql = "DELETE FROM rules WHERE id = ? RETURNING *";
        query(sql)
            .bind(id)
            .map(|row| Self::from_row(&row))
            .fetch_one(pool)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::NewRequest;
    use crate::models::condition::{Collection, Condition, Operator};
    use crate::models::ip_list::IpListStore;
    use crate::models::transformation::TransformationPipeline;
    use chrono::Utc;
    use serial_test::serial;
    use std::borrow::Cow;
    use std::sync::{Arc, Mutex};

    fn make_request(is_tor: Option<bool>) -> NewRequest {
        NewRequest {
            ip_address: Some("8.8.8.8".to_string()),
            protocol: None,
            fqdn: None,
            path: None,
            query: None,
            city_name: None,
            country_name: None,
            country_code: None,
            user_agent: None,
            method: None,
            referer: None,
            content_type: None,
            accept_language: None,
            x_request_id: None,
            cookies: BTreeMap::new(),
            headers: BTreeMap::new(),
            body: None,
            post_args: BTreeMap::new(),
            query_args: BTreeMap::new(),
            basename: None,
            extension: None,
            is_tor,
            rule_id: None,
            created_at: Utc::now(),
        }
    }

    fn make_rule(is_tor: Option<bool>) -> CacheRule {
        let rule = Rule {
            id: 0,
            name: "test".to_string(),
            description: String::new(),
            weight: 100,
            mode: "enforce".to_string(),
            pipeline: "waf".to_string(),
            transformations: String::new(),
            allow: false,
            is_tor,
            ip_address: None,
            protocol: None,
            fqdn: None,
            path: None,
            query: None,
            city_name: None,
            country_name: None,
            country_code: None,
            user_agent: None,
            method: None,
            referer: None,
            content_type: None,
            accept_language: None,
            x_request_id: None,
            rate_limit_profile_id: None,
            rate_limit_profile_name: None,
            active: true,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        CacheRule::from_rule(&rule)
    }

    /// Helper para tests: empty IP list store.
    fn empty_store() -> IpListStore {
        IpListStore::empty()
    }

    /// Escenario: rule.is_tor = Some(true), request.is_tor = Some(true) → matches
    #[test]
    fn test_matches_tor_filter_match() {
        let rule = make_rule(Some(true));
        let request = make_request(Some(true));
        assert!(rule.matches(&request));
    }

    /// Escenario: rule.is_tor = Some(true), request.is_tor = Some(false) → no match
    #[test]
    fn test_matches_tor_filter_no_match() {
        let rule = make_rule(Some(true));
        let request = make_request(Some(false));
        assert!(!rule.matches(&request));
    }

    /// Escenario: rule.is_tor = None, request.is_tor = Some(true) → matches (neutral)
    #[test]
    fn test_matches_tor_filter_neutral() {
        let rule = make_rule(None);
        let request = make_request(Some(true));
        assert!(rule.matches(&request));
    }

    /// Escenario: rule.is_tor = Some(true), request.is_tor = None → no match (unknown = not Tor)
    #[test]
    fn test_matches_tor_filter_lazy_unknown() {
        let rule = make_rule(Some(true));
        let request = make_request(None);
        assert!(!rule.matches(&request));
    }

    /// Escenario (migrado de `test_cache_rule_from_rule_copies_is_tor`): la
    /// columna `is_tor` de la regla se proyecta a una condición `is_tor`/`@truthy`
    /// en `CacheRule`, que es el modelo de condiciones que decide ahora.
    ///
    /// Intención preservada del test original: `Some(true)` produce el filtro Tor
    /// activo, mientras que `None` y `Some(false)` no producen condición alguna
    /// (neutrales).
    #[test]
    fn test_cache_rule_from_rule_projects_is_tor_condition() {
        let tor = make_rule(Some(true));
        assert!(
            tor.conditions
                .iter()
                .any(|condition| condition.collection == Collection::IsTor
                    && matches!(condition.operator, Operator::Truthy)),
            "`is_tor = Some(true)` debe proyectarse a una condición `is_tor`/`@truthy`; \
             condiciones: {:?}",
            tor.conditions
        );

        for neutral in [None, Some(false)] {
            let cache = make_rule(neutral);
            assert!(
                cache
                    .conditions
                    .iter()
                    .all(|condition| condition.collection != Collection::IsTor),
                "`is_tor = {neutral:?}` es neutral y no debe proyectar condición; \
                 condiciones: {:?}",
                cache.conditions
            );
        }
    }

    // ── missing-header-fields: matcher ──

    /// Construye una `CacheRule` desde la base de `make_rule` y aplica los
    /// filtros que indique `configure` antes de compilar los regex.
    fn make_rule_with(configure: impl FnOnce(&mut Rule)) -> CacheRule {
        let mut cache = make_rule(None);
        configure(&mut cache.rule);
        CacheRule::from_rule(&cache.rule)
    }

    /// Construye un `NewRequest` desde la base de `make_request` y aplica los
    /// campos que indique `configure`.
    fn make_request_with(configure: impl FnOnce(&mut NewRequest)) -> NewRequest {
        let mut request = make_request(None);
        configure(&mut request);
        request
    }

    /// Escenario: Restricted field absent makes the rule not match.
    /// Regla con regex de `user_agent` y petición sin `user_agent` → NO casa.
    ///
    /// El brazo `(Some(_), None)` de `condition_matches` devuelve `false`: la regla
    /// restringe el campo y la petición no lo trae.
    #[test]
    fn test_matches_restricted_field_absent_does_not_match() {
        let rule = make_rule_with(|r| r.user_agent = Some("curl".to_string()));
        let request = make_request(None); // user_agent ausente

        assert!(
            !rule.matches(&request),
            "una regla que restringe user_agent no puede casar una petición sin esa cabecera"
        );
    }

    /// Escenario: Restricted field present and matching.
    /// Guardián: decide el regex; debe seguir pasando tras el refactor.
    #[test]
    fn test_matches_restricted_field_present_and_matching() {
        let rule = make_rule_with(|r| r.user_agent = Some(r"curl/8\.5".to_string()));
        let request = make_request_with(|q| q.user_agent = Some("curl/8.5".to_string()));

        assert!(
            rule.matches(&request),
            "el regex debe casar cuando el valor está presente y coincide"
        );
    }

    /// Escenario: Restricted field present and not matching.
    /// Guardián: con el valor presente decide el regex; debe seguir pasando tras
    /// el refactor.
    #[test]
    fn test_matches_restricted_field_present_and_not_matching() {
        let rule = make_rule_with(|r| r.user_agent = Some(r"curl/8\.5".to_string()));
        let request = make_request_with(|q| q.user_agent = Some("Mozilla/5.0".to_string()));

        assert!(
            !rule.matches(&request),
            "un regex que no casa con el valor presente → la regla NO casa"
        );
    }

    /// Escenario: One absent field discards a rule that matches on the others.
    /// `path` casa pero `x_request_id` está ausente → la regla NO casa.
    ///
    /// El `&&` cortocircuita en el primer campo restringido y ausente: los demás
    /// no llegan a evaluarse y la regla se descarta.
    #[test]
    fn test_matches_absent_field_discards_rule_matching_others() {
        let rule = make_rule_with(|r| {
            r.path = Some(r"^/admin$".to_string());
            r.x_request_id = Some(r"^req-".to_string());
        });
        let request = make_request_with(|q| q.path = Some("/admin".to_string()));

        assert!(
            !rule.matches(&request),
            "un único campo restringido y ausente descarta la regla aunque los demás casen"
        );
    }

    /// Escenario: An unrestricted field is neutral.
    /// Guardián: la regla sólo restringe `path`; los campos que no restringe
    /// (`user_agent`, `referer`, `x_request_id`, ausentes) son neutrales → casa.
    /// Vigila que el refactor no toque la neutralidad de `(None, _)`.
    #[test]
    fn test_matches_unrestricted_fields_are_neutral() {
        let rule = make_rule_with(|r| r.path = Some(r"^/admin$".to_string()));
        let request = make_request_with(|q| q.path = Some("/admin".to_string()));

        assert!(
            rule.matches(&request),
            "los campos que la regla no restringe deben ser neutrales aunque falten"
        );
    }

    /// Escenario: A present but empty header counts as absent.
    /// `from_request` colapsa la cabecera vacía a `None` y la regla NO casa.
    ///
    /// El colapso a `None` ocurre en `from_request` y el matcher descarta la
    /// regla por el brazo `(Some(_), None)`.
    #[test]
    fn test_matches_present_but_empty_header_counts_as_absent() {
        let mut headers = http::HeaderMap::new();
        headers.insert(http::header::REFERER, http::HeaderValue::from_static(""));
        let request = NewRequest::from_request(&headers, None, None);

        assert!(
            request.referer.is_none(),
            "una cabecera presente pero vacía debe colapsar a None"
        );

        let rule = make_rule_with(|r| r.referer = Some("https://example.com".to_string()));
        assert!(
            !rule.matches(&request),
            "una cabecera vacía cuenta como ausente → la regla NO casa"
        );
    }

    // ── captura de logs (copia privada del patrón de `journald_reader`) ──

    #[derive(Clone, Default)]
    struct CapturedLog(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for CapturedLog {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Ejecuta `f` con un subscriber a nivel DEBUG que graba cada evento y
    /// devuelve lo escrito. Es el único modo de observar el `debug!` del
    /// matcher.
    fn capture_debug<F: FnOnce()>(f: F) -> String {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let writer = CapturedLog(Arc::clone(&sink));
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .without_time()
            .with_writer(move || CapturedLog(Arc::clone(&writer.0)))
            .finish();

        tracing::subscriber::with_default(subscriber, f);

        let bytes = sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        String::from_utf8_lossy(&bytes).to_string()
    }

    /// Escenario: Restricted field absent makes the rule not match (diagnóstico).
    /// Un match descartado por campo ausente emite un `debug!` que nombra el
    /// campo y la regla.
    ///
    /// No se fija el texto literal del mensaje: sólo que nombre el campo y algo
    /// que identifique la regla (su nombre o su id).
    #[test]
    #[serial]
    fn test_matches_absent_field_emits_debug_diagnostic() {
        let rule = make_rule_with(|r| {
            r.id = 4242;
            r.name = "regla-diagnostico".to_string();
            r.user_agent = Some("curl".to_string());
        });
        let request = make_request(None);

        let log = capture_debug(|| {
            let _ = rule.matches(&request);
        });

        assert!(
            log.contains("user_agent"),
            "el diagnóstico debe nombrar el campo ausente; log capturado: {log:?}"
        );
        assert!(
            log.contains("regla-diagnostico") || log.contains("4242"),
            "el diagnóstico debe identificar la regla (nombre o id); log capturado: {log:?}"
        );
    }

    /// Escenario: A legitimate regex no-match is not diagnosed as an absent field.
    /// Con el valor presente y un regex que no casa NO se emite el `debug!` de
    /// campo ausente.
    ///
    /// Guardián: hoy pasa trivialmente (no hay diagnóstico alguno) y debe
    /// seguir pasando tras el refactor.
    #[test]
    #[serial]
    fn test_matches_legitimate_regex_no_match_emits_no_diagnostic() {
        let rule = make_rule_with(|r| {
            r.id = 4242;
            r.name = "regla-diagnostico".to_string();
            r.user_agent = Some("curl".to_string());
        });
        let request = make_request_with(|q| q.user_agent = Some("Mozilla/5.0".to_string()));

        let log = capture_debug(|| {
            let _ = rule.matches(&request);
        });

        assert!(
            !log.contains("user_agent"),
            "no debe diagnosticar campo ausente cuando el valor está presente; log: {log:?}"
        );
        assert!(
            !log.contains("regla-diagnostico"),
            "no debe nombrar la regla en un no-match legítimo por regex; log: {log:?}"
        );
    }

    // ── waf-transformations: el matcher aplica la pipeline ──

    /// Escenario 1.7: una evasión codificada casa con la transformación.
    ///
    /// Una regla con `transformations: "urlDecodeUni"` y patrón `\.\./` casa una
    /// petición cuyo `path` es `%2e%2e%2f`, porque la pipeline decodifica el valor
    /// antes de compararlo.
    ///
    /// La **misma** regla con la pipeline vacía NO casa: ese segundo aserto es la
    /// medida del agujero actual —el valor crudo `%2e%2e%2f` no contiene `../`— y
    /// es lo que justifica la funcionalidad.
    #[test]
    fn test_transformation_url_decode_uni_matches_encoded_traversal() {
        let request = make_request_with(|q| q.path = Some("%2e%2e%2f".to_string()));

        let rule = make_rule_with(|r| {
            r.transformations = "urlDecodeUni".to_string();
            r.path = Some(r"\.\./".to_string());
        });
        assert!(
            rule.matches(&request),
            "con la pipeline `urlDecodeUni` el path `%2e%2e%2f` debe decodificarse \
             a `../` y casar `\\.\\./`"
        );

        let rule_without_pipeline = make_rule_with(|r| {
            r.path = Some(r"\.\./".to_string());
        });
        assert!(
            !rule_without_pipeline.matches(&request),
            "sin pipeline el valor crudo `%2e%2e%2f` no casa `\\.\\./`: es la evasión \
             que hoy pasa sin ser detectada"
        );
    }

    /// Escenario 1.8: una pipeline encadenada casa la inyección SQL codificada.
    ///
    /// `urlDecodeUni,compressWhitespace` decodifica `%20` a espacio y colapsa los
    /// huecos, de modo que `1%20union%20select%201` casa `union\s+select`.
    #[test]
    fn test_transformation_url_decode_uni_and_compress_whitespace_matches_sql_injection() {
        let rule = make_rule_with(|r| {
            r.transformations = "urlDecodeUni,compressWhitespace".to_string();
            r.path = Some(r"union\s+select".to_string());
        });
        let request = make_request_with(|q| q.path = Some("1%20union%20select%201".to_string()));

        assert!(
            rule.matches(&request),
            "tras `urlDecodeUni,compressWhitespace`, `1%20union%20select%201` debe \
             casar `union\\s+select`"
        );
    }

    /// Escenario 1.9: con la pipeline vacía nada cambia (caracterización).
    ///
    /// Es la garantía de que ninguna regla existente cambia de comportamiento: las
    /// dos evasiones de 1.7 y 1.8 NO casan con la pipeline vacía —igual que antes
    /// de existir las transformaciones— y la pipeline vacía no copia el valor.
    #[test]
    fn test_empty_pipeline_keeps_the_old_behaviour_and_borrows() {
        let traversal = make_request_with(|q| q.path = Some("%2e%2e%2f".to_string()));
        let rule_traversal = make_rule_with(|r| r.path = Some(r"\.\./".to_string()));
        assert!(
            !rule_traversal.matches(&traversal),
            "la evasión de path traversal no casa sin pipeline"
        );

        let sqli = make_request_with(|q| q.path = Some("1%20union%20select%201".to_string()));
        let rule_sqli = make_rule_with(|r| r.path = Some(r"union\s+select".to_string()));
        assert!(
            !rule_sqli.matches(&sqli),
            "la inyección SQL codificada no casa sin pipeline"
        );

        // La pipeline vacía es la de la regla sin transformaciones y no copia el
        // valor: `apply` devuelve `Cow::Borrowed`.
        assert!(
            rule_traversal
                .conditions
                .iter()
                .all(|c| c.pipeline.is_empty()),
            "una regla sin `transformations` tiene la pipeline vacía"
        );
        let pipeline =
            TransformationPipeline::parse("").expect("la cadena vacía es una pipeline válida");
        let value = "%2e%2e%2f";
        assert!(
            matches!(pipeline.apply(value), Cow::Borrowed(_)),
            "la pipeline vacía no debe copiar el valor"
        );
    }

    /// Escenario del delta `rule-matching`: «La pipeline no se aplica al patrón».
    ///
    /// El caso que lo demuestra es el único en el que transformar el patrón
    /// cambiaría el resultado: con `lowercase` el valor `/ADMIN` pasa a `/admin`,
    /// y el patrón `[A-Z]+` —comparado **tal como se escribió**— ya no casa. Si la
    /// pipeline se aplicase también al patrón, `[A-Z]+` habría pasado a `[a-z]+`
    /// y la regla habría casado. El control sin pipeline cierra el argumento: el
    /// mismo patrón contra el mismo valor crudo sí casa, así que la diferencia
    /// entre los dos casos es exactamente lo que la pipeline hizo —tocar el valor
    /// y no el patrón—.
    #[test]
    fn test_transformation_applies_to_request_value_not_to_pattern() {
        let with_pipeline = make_rule_with(|r| {
            r.transformations = "lowercase".to_string();
            r.path = Some("[A-Z]+".to_string());
        });
        let without_pipeline = make_rule_with(|r| r.path = Some("[A-Z]+".to_string()));
        let request = make_request_with(|q| q.path = Some("/ADMIN".to_string()));

        assert!(
            !with_pipeline.matches(&request),
            "el valor se transforma a `/admin` y el patrón `[A-Z]+` se compara tal \
             como se escribió: la regla NO puede casar"
        );
        assert!(
            without_pipeline.matches(&request),
            "sin pipeline el mismo patrón sí casa el valor crudo: si esto no casara, \
             el test no distinguiría el patrón transformado del no transformado"
        );
    }

    /// Escenario 1.11: un campo restringido y ausente sigue ausente.
    ///
    /// Con la pipeline activa, un campo que la regla restringe y que la petición no
    /// trae sigue sin casar y sigue emitiendo el `debug!` que lo nombra.
    #[test]
    #[serial]
    fn test_absent_restricted_field_still_fails_and_diagnoses_with_pipeline() {
        let rule = make_rule_with(|r| {
            r.id = 4242;
            r.name = "regla-pipeline".to_string();
            r.transformations = "urlDecodeUni".to_string();
            r.user_agent = Some("curl".to_string());
        });
        let request = make_request(None); // user_agent ausente

        let mut matched = true;
        let log = capture_debug(|| {
            matched = rule.matches(&request);
        });

        assert!(
            !matched,
            "un campo restringido y ausente sigue sin casar con la pipeline activa"
        );
        assert!(
            log.contains("user_agent"),
            "el diagnóstico debe nombrar el campo ausente; log capturado: {log:?}"
        );
        assert!(
            log.contains("regla-pipeline") || log.contains("4242"),
            "el diagnóstico debe identificar la regla; log capturado: {log:?}"
        );
    }

    /// Escenario 1.12: la evidencia sale del mismo recorrido que decide el matcheo.
    ///
    /// - con la pipeline no vacía, `evaluate` devuelve por cada campo restringido
    ///   que casó el valor **transformado**;
    /// - con la pipeline vacía, `evidence` es `None`;
    /// - un campo que la regla no restringe nunca aparece en la evidencia.
    #[test]
    fn test_evaluate_evidence_contract() {
        // Caso 1: pipeline no vacía → evidencia con el valor transformado.
        let rule = make_rule_with(|r| {
            r.transformations = "lowercase".to_string();
            r.path = Some(r"(?i)^/admin$".to_string());
        });
        let request = make_request_with(|q| {
            q.path = Some("/ADMIN".to_string());
            q.user_agent = Some("curl".to_string());
        });
        let outcome = rule.evaluate(&request);

        assert!(
            outcome.matched,
            "el patrón insensible a mayúsculas casa `/ADMIN`"
        );
        assert!(
            outcome.evidence.is_some(),
            "con pipeline no vacía y un campo restringido que casó debe haber evidencia"
        );
        let evidence = outcome.evidence.unwrap_or_default();
        assert_eq!(
            evidence.get("path").map(String::as_str),
            Some("/admin"),
            "la evidencia debe llevar el valor transformado, no el crudo"
        );
        assert!(
            !evidence.contains_key("user_agent"),
            "un campo que la regla no restringe nunca aparece en la evidencia"
        );

        // Caso 2: pipeline vacía → sin evidencia.
        let rule_empty = make_rule_with(|r| r.path = Some(r"^/admin$".to_string()));
        let outcome_empty = rule_empty.evaluate(&make_request_with(|q| {
            q.path = Some("/admin".to_string());
        }));
        assert!(
            outcome_empty.matched,
            "la regla sin pipeline casa el valor crudo"
        );
        assert!(
            outcome_empty.evidence.is_none(),
            "sin pipeline no se emite evidencia"
        );
    }

    /// Una regla que **no** casa no emite evidencia, aunque algún campo evaluado
    /// antes del que falló haya casado.
    ///
    /// La cadena `&&` de [`CacheRule::evaluate`] cortocircuita: `path` se evalúa
    /// antes que `user_agent` y puede haber casado, pero la decisión final es
    /// «no casa» y la evidencia describe **esa** decisión. Sin este corte, un
    /// consumidor que registrase la evidencia sin mirar `matched` afirmaría que
    /// `path` casó en una petición que se descartó.
    ///
    /// El segundo tramo repite la evaluación con el `user_agent` presente —y
    /// casando— para que el aserto no pueda pasar por la razón equivocada: la
    /// misma petición **sí** casa y **sí** emite la evidencia de `path` cuando no
    /// hay ningún campo que falle.
    #[test]
    fn test_evaluate_no_match_emits_no_evidence() {
        // `path` casa tras `lowercase` (`/ADMIN` → `/admin`), pero `user_agent`
        // está restringido y ausente: la regla NO casa.
        let rule = make_rule_with(|r| {
            r.transformations = "lowercase".to_string();
            r.path = Some(r"^/admin$".to_string());
            r.user_agent = Some("curl".to_string());
        });
        let request = make_request_with(|q| {
            q.path = Some("/ADMIN".to_string());
            q.user_agent = None;
        });
        let outcome = rule.evaluate(&request);

        assert!(
            !outcome.matched,
            "la regla restringe `user_agent` y la petición no lo trae: NO casa"
        );
        assert!(
            outcome.evidence.is_none(),
            "una regla que no casa no debe emitir evidencia, aunque `path` haya \
             casado antes de fallar `user_agent`; evidencia: {:?}",
            outcome.evidence
        );

        // El `path` SÍ habría casado: con `user_agent` presente la regla casa y
        // emite la evidencia de `path` con el valor transformado.
        let request_with_ua = make_request_with(|q| {
            q.path = Some("/ADMIN".to_string());
            q.user_agent = Some("curl".to_string());
        });
        let outcome_with_ua = rule.evaluate(&request_with_ua);

        assert!(
            outcome_with_ua.matched,
            "con `user_agent` presente y casando, la regla casa"
        );
        let evidence = outcome_with_ua.evidence.unwrap_or_default();
        assert_eq!(
            evidence.get("path").map(String::as_str),
            Some("/admin"),
            "una regla que casa sí emite la evidencia de `path` con el valor transformado"
        );
    }

    // ── waf-condition-ir (F2a): caracterización del contrato que la proyección
    // a condiciones debe preservar ──
    //
    // Estos tests fijan la equivalencia observable de `evaluate()` sobre los 14
    // campos: mismo `matched` y misma forma de la evidencia. Verifican el contrato
    // de la proyección.

    /// Construye una `CacheRule` que restringe **solo** la colección indicada,
    /// con el patrón `^match-me$` y la pipeline `lowercase`.
    fn rule_restricting(collection: Collection) -> CacheRule {
        make_rule_with(|r| {
            r.transformations = "lowercase".to_string();
            let pattern = Some("^match-me$".to_string());
            match collection {
                Collection::IpAddress => r.ip_address = pattern,
                Collection::Protocol => r.protocol = pattern,
                Collection::Fqdn => r.fqdn = pattern,
                Collection::Path => r.path = pattern,
                Collection::Query => r.query = pattern,
                Collection::CityName => r.city_name = pattern,
                Collection::CountryName => r.country_name = pattern,
                Collection::CountryCode => r.country_code = pattern,
                Collection::UserAgent => r.user_agent = pattern,
                Collection::Method => r.method = pattern,
                Collection::Referer => r.referer = pattern,
                Collection::ContentType => r.content_type = pattern,
                Collection::AcceptLanguage => r.accept_language = pattern,
                Collection::RequestId => r.x_request_id = pattern,
                // Las cinco colecciones nuevas y la booleana no se proyectan
                // desde los 14 campos del modo simple; este helper de
                // caracterización solo recorre `Collection::ALL`, así que no las
                // toca.
                Collection::RequestCookies
                | Collection::RequestHeaders
                | Collection::ArgsGet
                | Collection::RequestBasename
                | Collection::RequestExtension
                | Collection::IsTor => {},
            }
        })
    }

    /// Construye un `NewRequest` que trae la colección indicada con el valor dado.
    fn request_carrying(collection: Collection, value: &str) -> NewRequest {
        make_request_with(|q| {
            let value = Some(value.to_string());
            match collection {
                Collection::IpAddress => q.ip_address = value,
                Collection::Protocol => q.protocol = value,
                Collection::Fqdn => q.fqdn = value,
                Collection::Path => q.path = value,
                Collection::Query => q.query = value,
                Collection::CityName => q.city_name = value,
                Collection::CountryName => q.country_name = value,
                Collection::CountryCode => q.country_code = value,
                Collection::UserAgent => q.user_agent = value,
                Collection::Method => q.method = value,
                Collection::Referer => q.referer = value,
                Collection::ContentType => q.content_type = value,
                Collection::AcceptLanguage => q.accept_language = value,
                Collection::RequestId => q.x_request_id = value,
                // Las colecciones nuevas se dejan con una entrada fija de
                // clave-valor para que la resolución real por clave funcione.
                Collection::RequestCookies => {
                    q.cookies.insert("clave".to_string(), "valor".to_string());
                },
                Collection::RequestHeaders => {
                    q.headers.insert("clave".to_string(), "valor".to_string());
                },
                Collection::ArgsGet => {
                    q.query_args
                        .insert("clave".to_string(), "valor".to_string());
                },
                Collection::RequestBasename => q.basename = value,
                Collection::RequestExtension => q.extension = value,
                // La colección booleana se resuelve desde `NewRequest::is_tor`.
                Collection::IsTor => q.is_tor = Some(true),
            }
        })
    }

    /// caracterización: verifica el comportamiento final.
    ///
    /// Escenario del delta: «La proyección de los 14 campos a condiciones es
    /// total y equivalente». Para cada uno de los 14 campos, una regla que lo
    /// restringe casa la petición que lo trae con el valor correcto —y emite su
    /// evidencia bajo el nombre del campo— y no casa la que lo trae con otro.
    #[test]
    fn test_evaluate_is_equivalent_over_the_fourteen_fields() {
        for collection in Collection::ALL {
            let rule = rule_restricting(collection);

            let matching = request_carrying(collection, "MATCH-ME");
            let outcome = rule.evaluate(&matching);
            assert!(
                outcome.matched,
                "la regla que restringe {collection:?} debe casar la petición que la trae"
            );
            let evidence = outcome.evidence.expect(
                "con pipeline no vacía y un campo restringido que casa debe haber evidencia",
            );
            assert_eq!(
                evidence.get(collection.field_name()).map(String::as_str),
                Some("match-me"),
                "la evidencia se anota bajo el nombre del campo, con el valor transformado"
            );

            let non_matching = request_carrying(collection, "otro");
            let outcome = rule.evaluate(&non_matching);
            assert!(
                !outcome.matched,
                "la regla que restringe {collection:?} no debe casar otro valor"
            );
            assert!(
                outcome.evidence.is_none(),
                "una regla que no casa no emite evidencia"
            );
        }
    }

    /// caracterización: verifica el comportamiento final.
    ///
    /// Regla que restringe `user_agent` con una petición sin `user_agent` → NO
    /// casa y no hay evidencia. Es el brazo `(Some(_), None)` del matcheo que la
    /// condición debe preservar.
    #[test]
    fn test_restricted_absent_field_does_not_match_and_has_no_evidence() {
        let rule = make_rule_with(|r| r.user_agent = Some("curl".to_string()));
        let request = make_request(None); // user_agent ausente

        let outcome = rule.evaluate(&request);

        assert!(
            !outcome.matched,
            "una regla que restringe `user_agent` no casa una petición sin esa cabecera"
        );
        assert!(
            outcome.evidence.is_none(),
            "sin match no hay evidencia; evidencia: {:?}",
            outcome.evidence
        );
    }

    /// caracterización: verifica el comportamiento final.
    ///
    /// La evidencia se anota bajo el nombre del campo con el valor
    /// **transformado**; con la pipeline vacía no hay evidencia.
    #[test]
    fn test_evidence_key_is_the_field_name_and_value_is_transformed() {
        let rule = make_rule_with(|r| {
            r.transformations = "lowercase".to_string();
            r.path = Some("^/admin$".to_string());
        });
        let request = make_request_with(|q| q.path = Some("/ADMIN".to_string()));

        let outcome = rule.evaluate(&request);
        assert!(
            outcome.matched,
            "tras `lowercase`, `/ADMIN` casa `^/admin$`"
        );
        let evidence = outcome.evidence.expect("debe haber evidencia");
        assert_eq!(
            evidence.get("path").map(String::as_str),
            Some("/admin"),
            "la evidencia se anota bajo `path` con el valor transformado"
        );

        let rule_empty = make_rule_with(|r| r.path = Some("^/admin$".to_string()));
        let outcome_empty = rule_empty.evaluate(&make_request_with(|q| {
            q.path = Some("/admin".to_string());
        }));
        assert!(outcome_empty.matched, "sin pipeline casa el valor crudo");
        assert!(
            outcome_empty.evidence.is_none(),
            "con la pipeline vacía no se emite evidencia"
        );
    }

    /// caracterización: verifica el comportamiento final.
    ///
    /// `is_tor` es una condición más del conjunto, evaluada en AND con las de los
    /// campos: una regla con `is_tor` y `path` casa solo si el path casa **y** la
    /// petición es Tor.
    #[test]
    fn test_is_tor_is_a_condition_evaluated_with_the_others() {
        let rule = make_rule_with(|r| {
            r.is_tor = Some(true);
            r.path = Some("^/admin$".to_string());
        });

        let non_tor = make_request_with(|q| {
            q.path = Some("/admin".to_string());
            q.is_tor = Some(false);
        });
        assert!(
            !rule.matches(&non_tor),
            "con `is_tor = Some(true)` una petición no-Tor no casa aunque `path` case"
        );

        let tor = make_request_with(|q| {
            q.path = Some("/admin".to_string());
            q.is_tor = Some(true);
        });
        assert!(
            rule.matches(&tor),
            "la misma petición marcada como Tor sí casa"
        );
    }

    // ── F2b-3: matcheo de la colección booleana `is_tor` ──

    /// Construye una `CacheRule` con un conjunto de condiciones **explícito**, sin
    /// proyectar los campos de la regla.
    fn make_rule_with_conditions(conditions: Vec<Condition>) -> CacheRule {
        let mut cache = make_rule(None);
        cache.conditions = conditions;
        cache
    }

    /// La condición booleana canónica de la colección `is_tor`.
    fn tor_condition() -> Condition {
        Condition {
            collection: Collection::IsTor,
            key: None,
            pipeline: TransformationPipeline::default(),
            operator: Operator::Truthy,
        }
    }

    /// Escenario del delta: «Una petición de Tor cumple la condición» y sus
    /// hermanos —`Some(false)` y `None` NO cumplen—.
    #[test]
    fn test_is_tor_condition_resolves_the_request_boolean() {
        let rule = make_rule_with_conditions(vec![tor_condition()]);

        assert!(
            rule.matches(&make_request(Some(true))),
            "`@truthy` cumple cuando el booleano de la petición es `true`"
        );
        assert!(
            !rule.matches(&make_request(Some(false))),
            "`@truthy` NO cumple con `Some(false)`"
        );
        assert!(
            !rule.matches(&make_request(None)),
            "`@truthy` NO cumple con `None`: la ausencia del dato es fail-open"
        );
    }

    /// Escenario del delta: «La ausencia del dato es fail-open y diagnostica».
    #[test]
    #[serial]
    fn test_is_tor_absence_emits_debug_naming_collection_and_rule() {
        let mut rule = make_rule_with_conditions(vec![tor_condition()]);
        rule.rule.id = 4242;
        rule.rule.name = "regla-tor-diagnostico".to_string();

        let log = capture_debug(|| {
            let _ = rule.matches(&make_request(None));
        });

        assert!(
            log.contains("is_tor"),
            "el diagnóstico debe nombrar la colección; log capturado: {log:?}"
        );
        assert!(
            log.contains("regla-tor-diagnostico") || log.contains("4242"),
            "el diagnóstico debe identificar la regla; log capturado: {log:?}"
        );
    }

    /// Escenario del delta: «La colección booleana no anota evidencia».
    #[test]
    fn test_is_tor_condition_does_not_annotate_evidence() {
        let path_condition = Condition {
            collection: Collection::Path,
            key: None,
            pipeline: TransformationPipeline::parse("lowercase").unwrap_or_default(),
            operator: Operator::Rx(Regex::new(r"^/admin/\d+$").unwrap()),
        };
        let rule = make_rule_with_conditions(vec![path_condition, tor_condition()]);
        let request = make_request_with(|q| {
            q.path = Some("/ADMIN/42".to_string());
            q.is_tor = Some(true);
        });

        let outcome = rule.evaluate(&request);
        assert!(
            outcome.matched,
            "la petición Tor con `path` casado cumple la regla"
        );
        let evidence = outcome.evidence.expect("debe haber evidencia de `path`");
        assert!(
            evidence.contains_key("path"),
            "la evidencia de `path` debe existir; evidencia: {evidence:?}"
        );
        assert!(
            !evidence.contains_key("is_tor"),
            "la colección booleana NO debe anotar evidencia; evidencia: {evidence:?}"
        );
    }

    // ── F2b-3: validación de la autoría avanzada ──

    /// Escenario: «Una condición de `is_tor` con `@truthy` se acepta».
    #[test]
    fn test_compile_accepts_is_tor_truthy() {
        let input = ConditionInput {
            collection: "is_tor".to_string(),
            key: None,
            transformations: String::new(),
            operator: Some("@truthy".to_string()),
            pattern: String::new(),
        };

        let condition = input
            .compile(&empty_store())
            .expect("`is_tor`/`@truthy` debe aceptarse");

        assert_eq!(condition.collection, Collection::IsTor);
        assert!(
            matches!(condition.operator, Operator::Truthy),
            "la condición compilada debe llevar el operador booleano"
        );
        assert!(condition.key.is_none(), "no admite clave");
        assert!(condition.pipeline.is_empty(), "no admite transformaciones");
    }

    /// Escenario: «`@truthy` en una colección de texto se rechaza (400)».
    #[test]
    fn test_compile_rejects_truthy_on_text_collection() {
        let input = ConditionInput {
            collection: "path".to_string(),
            key: None,
            transformations: String::new(),
            operator: Some("@truthy".to_string()),
            pattern: "^/admin$".to_string(),
        };

        assert!(
            input.compile(&empty_store()).is_err(),
            "`@truthy` fuera de `is_tor` debe rechazarse"
        );
    }

    /// Escenario: «`@rx` sobre `is_tor` se rechaza (400)».
    #[test]
    fn test_compile_rejects_rx_on_is_tor() {
        let input = ConditionInput {
            collection: "is_tor".to_string(),
            key: None,
            transformations: String::new(),
            operator: Some("@rx".to_string()),
            pattern: "true".to_string(),
        };

        assert!(
            input.compile(&empty_store()).is_err(),
            "`@rx` sobre `is_tor` debe rechazarse"
        );
    }

    /// Una condición de `is_tor` con `@truthy` exige patrón vacío, sin clave y sin
    /// transformaciones.
    #[test]
    fn test_compile_rejects_truthy_with_pattern_key_or_transformations() {
        let with_pattern = ConditionInput {
            collection: "is_tor".to_string(),
            key: None,
            transformations: String::new(),
            operator: Some("@truthy".to_string()),
            pattern: "true".to_string(),
        };
        assert!(
            with_pattern.compile(&empty_store()).is_err(),
            "`@truthy` exige patrón vacío"
        );

        let with_key = ConditionInput {
            collection: "is_tor".to_string(),
            key: Some("k".to_string()),
            transformations: String::new(),
            operator: Some("@truthy".to_string()),
            pattern: String::new(),
        };
        assert!(
            with_key.compile(&empty_store()).is_err(),
            "`@truthy` no admite clave"
        );

        let with_transformations = ConditionInput {
            collection: "is_tor".to_string(),
            key: None,
            transformations: "lowercase".to_string(),
            operator: Some("@truthy".to_string()),
            pattern: String::new(),
        };
        assert!(
            with_transformations.compile(&empty_store()).is_err(),
            "`@truthy` no admite transformaciones"
        );
    }

    // ── F2c-1: operadores de cadena ──

    /// Una condición con el operador indicado, para el matcheo.
    fn string_condition(
        collection: Collection,
        key: Option<&str>,
        transformations: &str,
        operator: Operator,
    ) -> Condition {
        Condition {
            collection,
            key: key.map(str::to_string),
            pipeline: TransformationPipeline::parse(transformations).unwrap_or_default(),
            operator,
        }
    }

    /// El operador `@pm` con su autómata insensible a mayúsculas ASCII. Espeja lo
    /// que `resolve_operator` construye en producción.
    fn pm_operator(patterns: &[&str]) -> Operator {
        Operator::Pm {
            patterns: patterns.iter().map(|p| (*p).to_string()).collect(),
            matcher: aho_corasick::AhoCorasick::builder()
                .ascii_case_insensitive(true)
                .build(patterns)
                .expect("autómata de `@pm`"),
        }
    }

    /// El operador `@ipMatch` con sus redes ya parseadas.
    fn ip_match_operator(networks: &[&str]) -> Operator {
        Operator::IpMatch(
            networks
                .iter()
                .map(|network| {
                    network
                        .parse::<ipnetwork::IpNetwork>()
                        .expect("red de `@ipMatch`")
                })
                .collect(),
        )
    }

    // ── F2c-3: helpers para los 8 nuevos operadores ──

    /// Helper para crear un operador `@gt` con el umbral indicado.
    fn gt_operator(threshold: i64) -> Operator {
        Operator::Gt(threshold)
    }

    /// Helper para crear un operador `@ge` con el umbral indicado.
    fn ge_operator(threshold: i64) -> Operator {
        Operator::Ge(threshold)
    }

    /// Helper para crear un operador `@lt` con el umbral indicado.
    fn lt_operator(threshold: i64) -> Operator {
        Operator::Lt(threshold)
    }

    /// Helper para crear un operador `@le` con el umbral indicado.
    fn le_operator(threshold: i64) -> Operator {
        Operator::Le(threshold)
    }

    /// Helper para crear un operador `@eq` con el umbral indicado.
    fn eq_operator(threshold: i64) -> Operator {
        Operator::Eq(threshold)
    }

    /// Helper para crear un operador `@validateByteRange` con los rangos indicados.
    fn validate_byte_range_operator(ranges: Vec<(u8, u8)>) -> Operator {
        Operator::ValidateByteRange(ranges)
    }

    /// Helper para crear un operador `@validateUrlEncoding`.
    fn validate_url_encoding_operator() -> Operator {
        Operator::ValidateUrlEncoding
    }

    /// Helper para crear un operador `@validateUtf8Encoding`.
    fn validate_utf8_encoding_operator() -> Operator {
        Operator::ValidateUtf8Encoding
    }

    /// 1.2 semántica de `@contains`.
    #[test]
    fn test_contains_operator_matches_and_is_case_sensitive() {
        let request = make_request_with(|q| q.user_agent = Some("Nikto/2.1.6".to_string()));

        let contains = make_rule_with_conditions(vec![string_condition(
            Collection::UserAgent,
            None,
            "",
            Operator::Contains("Nikto".to_string()),
        )]);
        assert!(
            contains.matches(&request),
            "`@contains` debe casar cuando el valor contiene el patrón"
        );

        let lowercase = make_rule_with_conditions(vec![string_condition(
            Collection::UserAgent,
            None,
            "",
            Operator::Contains("nikto".to_string()),
        )]);
        assert!(
            !lowercase.matches(&request),
            "`@contains` es sensible a mayúsculas: «nikto» no casa «Nikto/2.1.6»"
        );

        let absent = make_rule_with_conditions(vec![string_condition(
            Collection::UserAgent,
            None,
            "",
            Operator::Contains("sqlmap".to_string()),
        )]);
        assert!(
            !absent.matches(&request),
            "`@contains` no debe casar un patrón que el valor no contiene"
        );
    }

    /// 1.3 semántica de `@streq`.
    #[test]
    fn test_streq_operator_requires_exact_equality() {
        let request = make_request_with(|q| q.method = Some("POST".to_string()));

        let exact = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            Operator::Streq("POST".to_string()),
        )]);
        assert!(
            exact.matches(&request),
            "`@streq` debe casar con la igualdad exacta"
        );

        for (pattern, why) in [
            ("POST ", "un espacio de más"),
            ("post", "otra capitalización"),
            ("POS", "un prefijo"),
        ] {
            let rule = make_rule_with_conditions(vec![string_condition(
                Collection::Method,
                None,
                "",
                Operator::Streq(pattern.to_string()),
            )]);
            assert!(
                !rule.matches(&request),
                "`@streq` no debe casar «{pattern}» con el método «POST» ({why})"
            );
        }
    }

    /// 1.4 semántica de `@beginsWith`.
    #[test]
    fn test_begins_with_operator_anchors_at_the_start() {
        let request = make_request_with(|q| q.path = Some("/admin/login".to_string()));

        let begins = make_rule_with_conditions(vec![string_condition(
            Collection::Path,
            None,
            "",
            Operator::BeginsWith("/admin".to_string()),
        )]);
        assert!(
            begins.matches(&request),
            "`@beginsWith` debe casar cuando el valor empieza por el patrón"
        );

        for pattern in ["admin", "login"] {
            let rule = make_rule_with_conditions(vec![string_condition(
                Collection::Path,
                None,
                "",
                Operator::BeginsWith(pattern.to_string()),
            )]);
            assert!(
                !rule.matches(&request),
                "`@beginsWith` está anclado al principio: «{pattern}» no casa «/admin/login»"
            );
        }
    }

    /// 1.5 semántica de `@endsWith`.
    #[test]
    fn test_ends_with_operator_anchors_at_the_end() {
        let request = make_request_with(|q| q.path = Some("/uploads/shell.php".to_string()));

        let ends = make_rule_with_conditions(vec![string_condition(
            Collection::Path,
            None,
            "",
            Operator::EndsWith(".php".to_string()),
        )]);
        assert!(
            ends.matches(&request),
            "`@endsWith` debe casar cuando el valor termina por el patrón"
        );

        let inner = make_rule_with_conditions(vec![string_condition(
            Collection::Path,
            None,
            "",
            Operator::EndsWith("/uploads".to_string()),
        )]);
        assert!(
            !inner.matches(&request),
            "`@endsWith` está anclado al final: «/uploads» no casa «/uploads/shell.php»"
        );
    }

    /// 1.6 semántica de `@within`.
    #[test]
    fn test_within_operator_matches_the_value_against_the_list() {
        let request = make_request_with(|q| q.method = Some("POST".to_string()));

        let listed = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            Operator::Within(vec!["GET".to_string(), "POST".to_string()]),
        )]);
        assert!(
            listed.matches(&request),
            "`@within` debe casar cuando el valor es uno de los elementos de la lista"
        );

        let not_listed = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            Operator::Within(vec!["GET".to_string(), "HEAD".to_string()]),
        )]);
        assert!(
            !not_listed.matches(&request),
            "`@within` no debe casar cuando el valor no está en la lista"
        );

        // El constructor guarda los elementos tal cual: el recorte es del operador.
        let padded = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            Operator::Within(vec!["GET".to_string(), " POST ".to_string()]),
        )]);
        assert!(
            padded.matches(&request),
            "`@within` debe recortar los espacios de cada elemento antes de comparar"
        );

        // Un elemento vacío NO es un comodín.
        let with_empty = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            Operator::Within(vec!["GET".to_string(), String::new()]),
        )]);
        assert!(
            !with_empty.matches(&request),
            "un elemento vacío del patrón de `@within` no casa ningún valor"
        );
        assert!(
            !with_empty.matches(&make_request_with(|q| q.method = Some("GET".to_string()))),
            "un elemento vacío del patrón de `@within` tampoco casa el elemento no vacío"
        );

        // Inverso de `@contains`: aquí el valor es la aguja y el patrón el pajar.
        let contains = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            Operator::Contains("POST".to_string()),
        )]);
        assert!(
            contains.matches(&make_request_with(|q| q.method = Some("POST".to_string()))),
            "`@contains` casa cuando el valor contiene el patrón"
        );
        let within = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            Operator::Within(vec!["POST".to_string()]),
        )]);
        assert!(
            !within.matches(&make_request_with(
                |q| q.method = Some("POST, GET".to_string())
            )),
            "`@within` no casa un valor que contiene el elemento: la aguja y el pajar están \
             invertidos respecto de `@contains`"
        );
    }

    /// 1.7 semántica de `@unconditionalMatch`.
    #[test]
    fn test_unconditional_match_matches_any_present_value() {
        let path = make_rule_with_conditions(vec![string_condition(
            Collection::Path,
            None,
            "",
            Operator::UnconditionalMatch,
        )]);
        assert!(
            path.matches(&make_request_with(
                |q| q.path = Some("/cualquiera".to_string())
            )),
            "`@unconditionalMatch` debe casar cualquier valor de la colección presente"
        );

        let user_agent = make_rule_with_conditions(vec![string_condition(
            Collection::UserAgent,
            None,
            "",
            Operator::UnconditionalMatch,
        )]);
        assert!(
            user_agent.matches(&make_request_with(|q| q.user_agent = Some("x".to_string()))),
            "`@unconditionalMatch` debe casar cualquier valor de la colección presente"
        );

        assert!(
            !path.matches(&make_request(None)),
            "`@unconditionalMatch` NO casa si la petición no trae la colección: el brazo de la \
             colección ausente precede al operador (D2)"
        );
    }

    /// 1.8 contrato compartido: la pipeline se aplica al valor y nunca al patrón.
    #[test]
    fn test_string_operator_pipeline_applies_to_value_not_pattern() {
        let request = make_request_with(|q| q.method = Some("GET".to_string()));

        let lowered_value = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "lowercase",
            Operator::Streq("get".to_string()),
        )]);
        assert!(
            lowered_value.matches(&request),
            "con `t:lowercase` el valor «GET» se compara ya transformado como «get»"
        );

        let untransformed_pattern = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "lowercase",
            Operator::Streq("GET".to_string()),
        )]);
        assert!(
            !untransformed_pattern.matches(&request),
            "el patrón NO se transforma: «GET» no casa el valor transformado «get»"
        );

        let contains = make_rule_with_conditions(vec![string_condition(
            Collection::UserAgent,
            None,
            "lowercase",
            Operator::Contains("nikto".to_string()),
        )]);
        assert!(
            contains.matches(&make_request_with(
                |q| q.user_agent = Some("Nikto".to_string())
            )),
            "`@contains` decide sobre el valor transformado"
        );
    }

    /// 1.8 contrato compartido: una condición que no casa detiene la conjunción.
    #[test]
    fn test_string_operator_short_circuits_the_conjunction() {
        let rule = make_rule_with_conditions(vec![
            string_condition(
                Collection::Path,
                None,
                "",
                Operator::Contains("/admin".to_string()),
            ),
            string_condition(
                Collection::Method,
                None,
                "",
                Operator::Streq("GET".to_string()),
            ),
        ]);

        assert!(
            rule.matches(&make_request_with(|q| {
                q.path = Some("/admin/login".to_string());
                q.method = Some("GET".to_string());
            })),
            "la regla casa cuando las dos condiciones casan"
        );

        assert!(
            !rule.matches(&make_request_with(|q| {
                q.path = Some("/public".to_string());
                q.method = Some("GET".to_string());
            })),
            "una condición que no casa descarta la regla aunque la siguiente sí case"
        );
    }

    /// 1.8 contrato compartido: un operador de cadena sobre `is_tor` es incoherente.
    #[test]
    fn test_string_operator_on_is_tor_is_incoherent_and_does_not_match() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::IsTor,
            None,
            "",
            Operator::Contains("x".to_string()),
        )]);

        assert!(
            !rule.matches(&make_request(Some(true))),
            "un operador de cadena sobre la colección booleana no casa ni con `Some(true)`"
        );
    }

    /// 1.9 evidencia: el valor transformado, solo con pipeline no vacía.
    #[test]
    fn test_string_operator_evidence_contract() {
        // Colección de campo, pipeline no vacía: el valor transformado.
        let field = make_rule_with_conditions(vec![string_condition(
            Collection::UserAgent,
            None,
            "lowercase",
            Operator::Contains("nikto".to_string()),
        )]);
        let outcome = field.evaluate(&make_request_with(|q| {
            q.user_agent = Some("Nikto".to_string());
        }));
        assert!(
            outcome.matched,
            "`@contains` debe casar el valor transformado"
        );
        let evidence = outcome
            .evidence
            .expect("con pipeline no vacía debe haber evidencia");
        assert_eq!(
            evidence.get("user_agent").map(String::as_str),
            Some("nikto"),
            "la evidencia debe llevar el valor transformado bajo la clave de la colección"
        );

        // Colección con clave: la clave compuesta `colección[clave]`.
        let keyed = make_rule_with_conditions(vec![string_condition(
            Collection::RequestHeaders,
            Some("user-agent"),
            "lowercase",
            Operator::Contains("nikto".to_string()),
        )]);
        let request = make_request_with(|q| {
            q.headers
                .insert("user-agent".to_string(), "Nikto".to_string());
        });
        let outcome = keyed.evaluate(&request);
        assert!(outcome.matched, "la cabecera debe casar");
        let evidence = outcome
            .evidence
            .expect("con pipeline no vacía debe haber evidencia");
        assert_eq!(
            evidence
                .get("request_headers[user-agent]")
                .map(String::as_str),
            Some("nikto"),
            "la evidencia debe usar la clave compuesta para las colecciones con clave"
        );

        // Pipeline vacía: nadie anota evidencia.
        let plain = make_rule_with_conditions(vec![string_condition(
            Collection::UserAgent,
            None,
            "",
            Operator::Contains("Nikto".to_string()),
        )]);
        let outcome = plain.evaluate(&make_request_with(|q| {
            q.user_agent = Some("Nikto".to_string());
        }));
        assert!(outcome.matched, "`@contains` debe casar");
        assert!(
            outcome.evidence.is_none(),
            "con la pipeline vacía no se anota evidencia"
        );

        // `@unconditionalMatch` sigue el mismo contrato.
        let unconditional = make_rule_with_conditions(vec![string_condition(
            Collection::Path,
            None,
            "lowercase",
            Operator::UnconditionalMatch,
        )]);
        let outcome = unconditional.evaluate(&make_request_with(|q| {
            q.path = Some("/ADMIN".to_string());
        }));
        assert!(
            outcome.matched,
            "`@unconditionalMatch` casa la colección presente"
        );
        let evidence = outcome
            .evidence
            .expect("con pipeline no vacía debe haber evidencia");
        assert_eq!(
            evidence.get("path").map(String::as_str),
            Some("/admin"),
            "`@unconditionalMatch` anota el valor transformado"
        );

        let unconditional_plain = make_rule_with_conditions(vec![string_condition(
            Collection::Path,
            None,
            "",
            Operator::UnconditionalMatch,
        )]);
        let outcome = unconditional_plain.evaluate(&make_request_with(|q| {
            q.path = Some("/ADMIN".to_string());
        }));
        assert!(
            outcome.matched,
            "`@unconditionalMatch` casa la colección presente"
        );
        assert!(
            outcome.evidence.is_none(),
            "`@unconditionalMatch` con pipeline vacía no anota evidencia"
        );
    }

    /// 1.10 validación: los operadores de cadena se aceptan con patrón no vacío.
    #[test]
    fn test_compile_accepts_string_operators_with_non_empty_pattern() {
        let cases: [(&str, &str); 5] = [
            ("@contains", "OS"),
            ("@streq", "GET"),
            ("@beginsWith", "/admin"),
            ("@endsWith", ".php"),
            ("@within", "GET,POST"),
        ];

        for (operator, pattern) in cases {
            let input = ConditionInput {
                collection: "method".to_string(),
                key: None,
                transformations: String::new(),
                operator: Some(operator.to_string()),
                pattern: pattern.to_string(),
            };

            let compiled = input.compile(&empty_store());
            assert!(
                compiled.is_ok(),
                "«{operator}» con patrón no vacío debe compilarse; error: {:?}",
                compiled.err()
            );
            let condition = compiled.expect("compilada arriba");
            assert_eq!(
                condition.operator.name(),
                operator,
                "el operador compilado debe ser el de cadena pedido"
            );
            assert!(
                !matches!(condition.operator, Operator::Rx(_) | Operator::Truthy),
                "«{operator}» no puede degradarse a un operador de las variantes históricas"
            );
        }
    }

    /// 1.10 validación: los operadores de cadena exigen patrón no vacío.
    #[test]
    fn test_compile_rejects_empty_pattern_for_string_operators() {
        for operator in ["@contains", "@streq", "@beginsWith", "@endsWith", "@within"] {
            let accepted = ConditionInput {
                collection: "method".to_string(),
                key: None,
                transformations: String::new(),
                operator: Some(operator.to_string()),
                pattern: "OS".to_string(),
            };
            assert!(
                accepted.compile(&empty_store()).is_ok(),
                "«{operator}» con patrón no vacío debe aceptarse (control del par)"
            );

            let rejected = ConditionInput {
                pattern: String::new(),
                ..accepted
            };
            let error = rejected.compile(&empty_store()).err();
            assert!(
                matches!(error, Some(AppError::InvalidInput(_))),
                "«{operator}» con patrón vacío debe rechazarse con `InvalidInput`; error: {error:?}"
            );
        }
    }

    /// 1.10 validación: `@unconditionalMatch` exige patrón vacío.
    #[test]
    fn test_compile_accepts_unconditional_match_with_empty_pattern_and_rejects_a_pattern() {
        let accepted = ConditionInput {
            collection: "path".to_string(),
            key: None,
            transformations: String::new(),
            operator: Some("@unconditionalMatch".to_string()),
            pattern: String::new(),
        };
        let compiled = accepted.compile(&empty_store());
        assert!(
            compiled.is_ok(),
            "`@unconditionalMatch` con patrón vacío debe aceptarse; error: {:?}",
            compiled.err()
        );
        assert_eq!(
            compiled.expect("compilada arriba").operator.name(),
            "@unconditionalMatch",
            "el operador compilado debe ser `@unconditionalMatch`"
        );

        let rejected = ConditionInput {
            pattern: "x".to_string(),
            ..accepted
        };
        let error = rejected.compile(&empty_store()).err();
        assert!(
            matches!(error, Some(AppError::InvalidInput(_))),
            "`@unconditionalMatch` con patrón debe rechazarse con `InvalidInput`; error: {error:?}"
        );
    }

    /// 1.10 validación: un operador fuera del vocabulario se rechaza.
    #[test]
    fn test_compile_rejects_unknown_operator() {
        let input = ConditionInput {
            collection: "ip_address".to_string(),
            key: None,
            transformations: String::new(),
            operator: Some("@detectSQLi".to_string()),
            pattern: "10.0.0.0/8".to_string(),
        };

        let error = input.compile(&empty_store()).err();
        assert!(
            matches!(error, Some(AppError::InvalidInput(_))),
            "`@detectSQLi` (reservado para F5, fuera de alcance) debe rechazarse con `InvalidInput`; error: {error:?}"
        );
    }

    /// 1.10 validación: un operador de cadena sobre `is_tor` se rechaza.
    #[test]
    fn test_compile_rejects_string_operator_on_is_tor() {
        for operator in ["@contains", "@streq", "@beginsWith", "@endsWith", "@within"] {
            let input = ConditionInput {
                collection: "is_tor".to_string(),
                key: None,
                transformations: String::new(),
                operator: Some(operator.to_string()),
                pattern: "x".to_string(),
            };

            let error = input.compile(&empty_store()).err();
            assert!(
                matches!(error, Some(AppError::InvalidInput(_))),
                "«{operator}» sobre la colección booleana debe rechazarse con `InvalidInput`; \
                 error: {error:?}"
            );
        }
    }

    /// 1.11 el patrón de `@within` se canoniza a elementos recortados por coma.
    #[test]
    fn test_compile_canonicalizes_the_within_pattern() {
        for pattern in ["GET, POST", "GET ,POST"] {
            let input = ConditionInput {
                collection: "method".to_string(),
                key: None,
                transformations: String::new(),
                operator: Some("@within".to_string()),
                pattern: pattern.to_string(),
            };

            let compiled = input.compile(&empty_store());
            assert!(
                compiled.is_ok(),
                "«{pattern}» debe compilarse como `@within`; error: {:?}",
                compiled.err()
            );
            let condition = compiled.expect("compilada arriba");
            assert_eq!(
                &*condition.operator.pattern(),
                "GET,POST",
                "el patrón canónico de `@within` recorta los espacios y une por coma sin espacios"
            );
        }
    }

    // ── F2c-1 (remediación): validación por el patrón canónico y descartes ──

    /// Escenario (rules/spec): «Un operador de cadena con patrón vacío se
    /// rechaza (400)».
    ///
    /// Un patrón de `@within` formado **solo por espacios** se canoniza a la
    /// cadena vacía; validar el crudo lo aceptaría y la lectura lo descartaría
    /// después, dejando la regla sin condiciones —neutral, casa toda petición—.
    /// Se valida el **canónico** y se rechaza.
    #[test]
    fn test_compile_rejects_within_pattern_of_only_spaces() {
        for pattern in [" ", "\t", "   "] {
            let input = ConditionInput {
                collection: "method".to_string(),
                key: None,
                transformations: String::new(),
                operator: Some("@within".to_string()),
                pattern: pattern.to_string(),
            };

            let error = input.compile(&empty_store()).err();
            assert!(
                matches!(error, Some(AppError::InvalidInput(_))),
                "«@within» con patrón de solo espacios ({pattern:?}) debe rechazarse con \
                 `InvalidInput`; error: {error:?}"
            );
        }
    }

    /// Escenario (rules/spec): «`@rx` y los operadores de cadena SHALL exigir un
    /// patrón **no vacío**».
    ///
    /// `Regex::new("")` compila y casaría cualquier valor presente —un
    /// `@unconditionalMatch` encubierto—, así que se exige patrón no vacío
    /// **antes** de compilar.
    #[test]
    fn test_compile_rejects_empty_rx_pattern() {
        let input = ConditionInput {
            collection: "path".to_string(),
            key: None,
            transformations: String::new(),
            operator: Some("@rx".to_string()),
            pattern: String::new(),
        };

        let error = input.compile(&empty_store()).err();
        assert!(
            matches!(error, Some(AppError::InvalidInput(_))),
            "«@rx» con patrón vacío debe rechazarse con `InvalidInput`; error: {error:?}"
        );
    }

    /// Escenario (rules/spec): «Al leer, el sistema SHALL reconstruir el operador
    /// desde el nombre y el patrón persistidos».
    ///
    /// `operator_from_row` acepta los cuatro operadores nuevos con su patrón
    /// canónico —incluido `@unconditionalMatch` con patrón vacío—.
    #[test]
    fn test_operator_from_row_accepts_the_new_operators() {
        let cases: [(Collection, &str, &str, &str); 4] = [
            (Collection::Path, "path", "@beginsWith", "/admin"),
            (Collection::Path, "path", "@endsWith", ".php"),
            (Collection::Method, "method", "@within", "GET,POST"),
            (Collection::Referer, "referer", "@unconditionalMatch", ""),
        ];

        for (collection, name, operator_name, pattern) in cases {
            let operator = operator_from_row(
                7,
                collection,
                name,
                operator_name,
                pattern,
                false,
                false,
                &empty_store(),
            )
            .unwrap_or_else(|| panic!("«{operator_name}» sobre «{name}» debe reconstruirse"));
            assert_eq!(
                operator.name(),
                operator_name,
                "el operador reconstruido debe ser «{operator_name}»"
            );
            assert_eq!(
                &*operator.pattern(),
                pattern,
                "el patrón reconstruido de «{operator_name}» debe ser el canónico"
            );
        }
    }

    /// Escenario (rules/spec): «Una fila incoherente con su operador se descarta
    /// con diagnóstico».
    ///
    /// `@unconditionalMatch` con patrón **no** vacío se descarta.
    #[test]
    fn test_operator_from_row_discards_unconditional_match_with_pattern() {
        let discarded = operator_from_row(
            7,
            Collection::Referer,
            "referer",
            "@unconditionalMatch",
            "x",
            false,
            false,
            &empty_store(),
        );
        assert!(
            discarded.is_none(),
            "«@unconditionalMatch» con patrón debe descartarse"
        );
    }

    /// Escenario (rules/spec): el descarte de una fila irresoluble deja
    /// **diagnóstico**.
    ///
    /// El descarte de una fila `@rx` —patrón vacío o no compilable— emite un
    /// `warn!` que nombra la colección y el operador. Se observa con el
    /// subscriber de `capture_debug`, que captura también los eventos `warn!`.
    #[test]
    #[serial]
    fn test_operator_from_row_discard_emits_warn_diagnostic() {
        let log = capture_debug(|| {
            let empty = operator_from_row(
                7,
                Collection::Path,
                "path",
                "@rx",
                "",
                false,
                false,
                &IpListStore::empty(),
            );
            assert!(empty.is_none(), "«@rx» con patrón vacío debe descartarse");
            let uncompilable = operator_from_row(
                7,
                Collection::Query,
                "query",
                "@rx",
                "(",
                false,
                false,
                &IpListStore::empty(),
            );
            assert!(
                uncompilable.is_none(),
                "«@rx» con patrón no compilable debe descartarse"
            );
            // `@pm` con un patrón de solo espacios: no deja ningún elemento.
            let pm_blank = operator_from_row(
                7,
                Collection::UserAgent,
                "user_agent",
                "@pm",
                "   ",
                false,
                false,
                &IpListStore::empty(),
            );
            assert!(pm_blank.is_none(), "«@pm» sin patrones debe descartarse");
            // `@ipMatch` con un elemento irresoluble.
            let ip_unresolvable = operator_from_row(
                7,
                Collection::IpAddress,
                "ip_address",
                "@ipMatch",
                "10.0.0.0/8,192.168.999.999",
                false,
                false,
                &IpListStore::empty(),
            );
            assert!(
                ip_unresolvable.is_none(),
                "«@ipMatch» con un elemento irresoluble debe descartarse"
            );
        });

        assert!(
            log.contains("path") && log.contains("@rx"),
            "el diagnóstico del patrón vacío debe nombrar la colección y el operador; log: {log:?}"
        );
        assert!(
            log.contains("query"),
            "el diagnóstico del patrón no compilable debe nombrar la colección; log: {log:?}"
        );
        assert!(
            log.contains("user_agent") && log.contains("@pm"),
            "el diagnóstico de «@pm» debe nombrar la colección y el operador; log: {log:?}"
        );
        assert!(
            log.contains("ip_address") && log.contains("@ipMatch"),
            "el diagnóstico de «@ipMatch» debe nombrar la colección y el operador; log: {log:?}"
        );
    }

    // ── F2c-3: tests de `operator_from_row` para los 8 nuevos operadores ──

    /// 1.3 `operator_from_row` acepta los 8 operadores nuevos con su patrón canónico.
    #[test]
    fn test_operator_from_row_accepts_the_8_new_operators() {
        let cases: [(Collection, &str, &str, &str); 8] = [
            (Collection::Method, "method", "@gt", "100"),
            (Collection::Method, "method", "@ge", "100"),
            (Collection::Method, "method", "@lt", "100"),
            (Collection::Method, "method", "@le", "100"),
            (Collection::Method, "method", "@eq", "100"),
            (
                Collection::Method,
                "method",
                "@validateByteRange",
                "10,13,32-126",
            ),
            (Collection::Query, "query", "@validateUrlEncoding", ""),
            (Collection::Query, "query", "@validateUtf8Encoding", ""),
        ];

        for (collection, name, operator_name, pattern) in cases {
            let operator = operator_from_row(
                7,
                collection,
                name,
                operator_name,
                pattern,
                false,
                false,
                &empty_store(),
            )
            .unwrap_or_else(|| panic!("«{operator_name}» sobre «{name}» debe reconstruirse"));
            assert_eq!(
                operator.name(),
                operator_name,
                "el operador reconstruido debe ser «{operator_name}»"
            );
            assert_eq!(
                &*operator.pattern(),
                pattern,
                "el patrón reconstruido de «{operator_name}» debe ser el canónico"
            );
        }
    }

    /// 1.3 Un comparador con patrón no numérico se descarta.
    #[test]
    fn test_operator_from_row_discards_comparator_with_non_numeric_pattern() {
        for operator in ["@gt", "@ge", "@lt", "@le", "@eq"] {
            let discarded = operator_from_row(
                7,
                Collection::Method,
                "method",
                operator,
                "abc",
                false,
                false,
                &IpListStore::empty(),
            );
            assert!(
                discarded.is_none(),
                "«{operator}» con patrón no numérico debe descartarse"
            );
        }
    }

    /// 1.3 `@validateByteRange` con token mal formado se descarta.
    #[test]
    fn test_operator_from_row_discards_validate_byte_range_with_malformed_token() {
        for pattern in ["10,300-400", "10,,13", "10-", "-10", "abc", "256"] {
            let discarded = operator_from_row(
                7,
                Collection::Method,
                "method",
                "@validateByteRange",
                pattern,
                false,
                false,
                &IpListStore::empty(),
            );
            assert!(
                discarded.is_none(),
                "`@validateByteRange` con token mal formado «{pattern}» debe descartarse"
            );
        }
    }

    /// 1.3 Validador de codificación con patrón no vacío se descarta.
    #[test]
    fn test_operator_from_row_discards_encoding_validator_with_non_empty_pattern() {
        for operator in ["@validateUrlEncoding", "@validateUtf8Encoding"] {
            let discarded = operator_from_row(
                7,
                Collection::Query,
                "query",
                operator,
                "x",
                false,
                false,
                &empty_store(),
            );
            assert!(
                discarded.is_none(),
                "«{operator}» con patrón no vacío debe descartarse"
            );
        }
    }

    /// 1.3 Cualquiera de los 8 operadores sobre `is_tor` se descarta.
    #[test]
    fn test_operator_from_row_discards_new_operators_on_is_tor() {
        let operators = [
            ("@gt", "100"),
            ("@ge", "100"),
            ("@lt", "100"),
            ("@le", "100"),
            ("@eq", "100"),
            ("@validateByteRange", "32-126"),
            ("@validateUrlEncoding", ""),
            ("@validateUtf8Encoding", ""),
        ];
        for (operator, pattern) in operators {
            let discarded = operator_from_row(
                7,
                Collection::IsTor,
                "is_tor",
                operator,
                pattern,
                false,
                false,
                &IpListStore::empty(),
            );
            assert!(
                discarded.is_none(),
                "«{operator}» sobre `is_tor` debe descartarse"
            );
        }
    }

    /// 1.3 El descarte de los 8 operadores nuevos emite diagnóstico `warn!`.
    #[test]
    #[serial]
    fn test_operator_from_row_new_operators_discard_emits_warn_diagnostic() {
        let log = capture_debug(|| {
            // Comparador con patrón no numérico
            let cmp_discarded = operator_from_row(
                7,
                Collection::Method,
                "method",
                "@gt",
                "abc",
                false,
                false,
                &IpListStore::empty(),
            );
            assert!(cmp_discarded.is_none());

            // `@validateByteRange` con token mal formado
            let vbr_discarded = operator_from_row(
                7,
                Collection::Method,
                "method",
                "@validateByteRange",
                "10,300-400",
                false,
                false,
                &IpListStore::empty(),
            );
            assert!(vbr_discarded.is_none());

            // Validador de codificación con patrón no vacío
            let enc_discarded = operator_from_row(
                7,
                Collection::Query,
                "query",
                "@validateUrlEncoding",
                "x",
                false,
                false,
                &IpListStore::empty(),
            );
            assert!(enc_discarded.is_none());

            // Comparador sobre `is_tor`
            let tor_discarded = operator_from_row(
                7,
                Collection::IsTor,
                "is_tor",
                "@gt",
                "100",
                false,
                false,
                &empty_store(),
            );
            assert!(tor_discarded.is_none());
        });

        // Verificar que los diagnósticos nombran la colección y el operador
        assert!(
            log.contains("method") && log.contains("@gt"),
            "el diagnóstico del comparador debe nombrar la colección y el operador; log: {log:?}"
        );
        assert!(
            log.contains("method") && log.contains("@validateByteRange"),
            "el diagnóstico de `@validateByteRange` debe nombrar la colección y el operador; log: {log:?}"
        );
        assert!(
            log.contains("query") && log.contains("@validateUrlEncoding"),
            "el diagnóstico de `@validateUrlEncoding` debe nombrar la colección y el operador; log: {log:?}"
        );
        assert!(
            log.contains("is_tor") && log.contains("@gt"),
            "el diagnóstico del comparador sobre `is_tor` debe nombrar la colección y el operador; log: {log:?}"
        );
    }

    /// Escenario (rule-matching/spec): «`@endsWith` casa por el final y no por el
    /// principio» sobre una colección **derivada**.
    ///
    /// La colección del escenario es `request_basename`; se añade además un
    /// operador de cadena sobre `request_extension` para cubrir ambas colecciones
    /// derivadas de F2b-2a.
    #[test]
    fn test_string_operator_over_a_derived_collection() {
        let by_basename = make_rule_with_conditions(vec![string_condition(
            Collection::RequestBasename,
            None,
            "",
            Operator::EndsWith(".exe".to_string()),
        )]);

        assert!(
            by_basename.matches(&make_request_with(
                |q| q.basename = Some("setup.exe".to_string())
            )),
            "`@endsWith` debe casar el basename que termina por el patrón"
        );
        assert!(
            !by_basename.matches(&make_request_with(
                |q| q.basename = Some("setup.exe.txt".to_string())
            )),
            "`@endsWith` está anclado al final: «.exe» no casa «setup.exe.txt»"
        );

        let by_extension = make_rule_with_conditions(vec![string_condition(
            Collection::RequestExtension,
            None,
            "",
            Operator::Streq("exe".to_string()),
        )]);
        assert!(
            by_extension.matches(&make_request_with(|q| q.extension = Some("exe".to_string()))),
            "un operador de cadena debe funcionar sobre `request_extension`"
        );
    }

    // ── F2c-3: operadores de comparación numérica y validadores de formato ──

    /// 1.1 `@gt` casa cuando el valor parseado es estrictamente mayor que el patrón.
    #[test]
    fn test_gt_operator_matches_when_value_greater_than_threshold() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            gt_operator(100),
        )]);

        assert!(
            rule.matches(&make_request_with(|q| q.method = Some("101".to_string()))),
            "`@gt 100` debe casar con valor 101"
        );
        assert!(
            !rule.matches(&make_request_with(|q| q.method = Some("100".to_string()))),
            "`@gt 100` NO debe casar con valor 100 (igualdad)"
        );
        assert!(
            !rule.matches(&make_request_with(|q| q.method = Some("99".to_string()))),
            "`@gt 100` NO debe casar con valor 99"
        );
    }

    /// 1.1 `@ge` casa cuando el valor parseado es mayor o igual que el patrón.
    #[test]
    fn test_ge_operator_matches_when_value_greater_or_equal_than_threshold() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            ge_operator(10),
        )]);

        assert!(
            rule.matches(&make_request_with(|q| q.method = Some("11".to_string()))),
            "`@ge 10` debe casar con valor 11"
        );
        assert!(
            rule.matches(&make_request_with(|q| q.method = Some("10".to_string()))),
            "`@ge 10` debe casar con valor 10 (igualdad incluida)"
        );
        assert!(
            !rule.matches(&make_request_with(|q| q.method = Some("9".to_string()))),
            "`@ge 10` NO debe casar con valor 9"
        );
    }

    /// 1.1 `@lt` casa cuando el valor parseado es estrictamente menor que el patrón.
    #[test]
    fn test_lt_operator_matches_when_value_less_than_threshold() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            lt_operator(100),
        )]);

        assert!(
            rule.matches(&make_request_with(|q| q.method = Some("99".to_string()))),
            "`@lt 100` debe casar con valor 99"
        );
        assert!(
            !rule.matches(&make_request_with(|q| q.method = Some("100".to_string()))),
            "`@lt 100` NO debe casar con valor 100 (igualdad)"
        );
        assert!(
            !rule.matches(&make_request_with(|q| q.method = Some("101".to_string()))),
            "`@lt 100` NO debe casar con valor 101"
        );
    }

    /// 1.1 `@le` casa cuando el valor parseado es menor o igual que el patrón.
    #[test]
    fn test_le_operator_matches_when_value_less_or_equal_than_threshold() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            le_operator(10),
        )]);

        assert!(
            rule.matches(&make_request_with(|q| q.method = Some("9".to_string()))),
            "`@le 10` debe casar con valor 9"
        );
        assert!(
            rule.matches(&make_request_with(|q| q.method = Some("10".to_string()))),
            "`@le 10` debe casar con valor 10 (igualdad incluida)"
        );
        assert!(
            !rule.matches(&make_request_with(|q| q.method = Some("11".to_string()))),
            "`@le 10` NO debe casar con valor 11"
        );
    }

    /// 1.1 `@eq` compara como número (010 == 10) y convive con `@streq` (cadena: 010 ≠ 10).
    #[test]
    fn test_eq_operator_compares_numerically_and_differs_from_streq() {
        let eq_rule = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            eq_operator(10),
        )]);
        let streq_rule = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            Operator::Streq("10".to_string()),
        )]);

        // Valor con ceros a la izquierda: @eq casa (numérico), @streq NO casa (cadena)
        assert!(
            eq_rule.matches(&make_request_with(|q| q.method = Some("010".to_string()))),
            "`@eq 10` debe casar con «010» (comparación numérica)"
        );
        assert!(
            !streq_rule.matches(&make_request_with(|q| q.method = Some("010".to_string()))),
            "`@streq 10` NO debe casar con «010» (comparación de cadena)"
        );

        // Valor sin ceros: ambos casan
        assert!(
            eq_rule.matches(&make_request_with(|q| q.method = Some("10".to_string()))),
            "`@eq 10` debe casar con «10»"
        );
        assert!(
            streq_rule.matches(&make_request_with(|q| q.method = Some("10".to_string()))),
            "`@streq 10` debe casar con «10»"
        );

        // Valor distinto numéricamente: @eq no casa
        assert!(
            !eq_rule.matches(&make_request_with(|q| q.method = Some("9".to_string()))),
            "`@eq 10` NO debe casar con «9»"
        );
    }

    /// 1.1 Un valor no numérico no casa con ningún comparador y emite `debug!`.
    #[test]
    #[serial]
    fn test_non_numeric_value_does_not_match_any_comparator_and_emits_debug() {
        let comparators: [(&str, Operator); 5] = [
            ("@gt", gt_operator(100)),
            ("@ge", ge_operator(100)),
            ("@lt", lt_operator(100)),
            ("@le", le_operator(100)),
            ("@eq", eq_operator(100)),
        ];

        let non_numeric_values = ["abc", "10.5", "12abc", "not-a-number"];

        for (op_name, operator) in comparators {
            for value in non_numeric_values {
                let rule = make_rule_with_conditions(vec![string_condition(
                    Collection::Method,
                    None,
                    "",
                    operator.clone(),
                )]);

                let log = capture_debug(|| {
                    let matched =
                        rule.matches(&make_request_with(|q| q.method = Some(value.to_string())));
                    assert!(
                        !matched,
                        "`{op_name}` no debe casar con valor no numérico «{value}»"
                    );
                });

                assert!(
                    log.contains("method") && log.contains(op_name),
                    "`{op_name}` con valor «{value}» debe emitir debug! nombrando colección y operador; log: {log:?}"
                );
            }
        }
    }

    /// 1.1 La comparación es entera, no lexicográfica (10 > 9, no "10" < "9").
    #[test]
    fn test_comparator_is_numeric_not_lexicographic() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            gt_operator(9),
        )]);

        assert!(
            rule.matches(&make_request_with(|q| q.method = Some("10".to_string()))),
            "`@gt 9` debe casar con 10 (comparación entera: 10 > 9)"
        );
        // Si fuera lexicográfico, "10" < "9" y no casaría
    }

    /// 1.1 Evidencia: un comparador con pipeline no vacía anota el valor transformado.
    #[test]
    fn test_comparator_evidence_with_non_empty_pipeline() {
        let pipeline = "lowercase";
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            pipeline,
            gt_operator(5),
        )]);

        let request = make_request_with(|q| q.method = Some("10".to_string()));
        let outcome = rule.evaluate(&request);

        assert!(outcome.matched, "la regla debe casar");
        let evidence = outcome
            .evidence
            .expect("con pipeline no vacía debe haber evidencia");
        assert_eq!(
            evidence.get("method"),
            Some(&"10".to_string()),
            "la evidencia debe anotar el valor transformado bajo la clave de la colección"
        );
    }

    /// 1.1 Evidencia: un comparador con pipeline vacía NO anota evidencia.
    #[test]
    fn test_comparator_no_evidence_with_empty_pipeline() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            gt_operator(5),
        )]);

        let request = make_request_with(|q| q.method = Some("10".to_string()));
        let outcome = rule.evaluate(&request);

        assert!(outcome.matched, "la regla debe casar");
        assert!(
            outcome.evidence.is_none(),
            "con pipeline vacía NO debe anotarse evidencia"
        );
    }

    /// 1.1 Colección ausente: comparador es neutral (fail-open).
    #[test]
    fn test_comparator_absent_collection_is_neutral() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::UserAgent,
            None,
            "",
            gt_operator(100),
        )]);

        let request = make_request_with(|q| q.user_agent = None);
        let outcome = rule.evaluate(&request);

        assert!(
            !outcome.matched,
            "colección ausente no casa (neutral, fail-open)"
        );
    }

    /// 1.1 `@validateByteRange` casa si algún byte está fuera de los rangos permitidos.
    #[test]
    fn test_validate_byte_range_matches_when_byte_outside_allowed_ranges() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::Method,
            None,
            "",
            validate_byte_range_operator(vec![(32, 126)]),
        )]);

        // Byte de control (0x0A = LF) fuera de 32-126
        let request_with_control =
            make_request_with(|q| q.method = Some(format!("GET{}", char::from(0x0A))));
        assert!(
            rule.matches(&request_with_control),
            "`@validateByteRange 32-126` debe casar con byte 0x0A fuera de rango"
        );

        // Solo bytes imprimibles (32-126) -> NO casa
        let clean_request = make_request_with(|q| q.method = Some("GET".to_string()));
        assert!(
            !rule.matches(&clean_request),
            "`@validateByteRange 32-126` NO debe casar con solo bytes 32-126"
        );
    }

    /// 1.1 `@validateUrlEncoding` casa con escape mal formado.
    #[test]
    fn test_validate_url_encoding_matches_on_malformed_escape() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::Query,
            None,
            "",
            validate_url_encoding_operator(),
        )]);

        // Escape incompleto
        assert!(
            rule.matches(&make_request_with(|q| q.query = Some("foo%".to_string()))),
            "`@validateUrlEncoding` debe casar con escape incompleto «%»"
        );
        // Escape con un solo hex
        assert!(
            rule.matches(&make_request_with(|q| q.query = Some("foo%2".to_string()))),
            "`@validateUrlEncoding` debe casar con escape de un solo hex «%2»"
        );
        // Escape con no-hex
        assert!(
            rule.matches(&make_request_with(|q| q.query = Some("foo%GG".to_string()))),
            "`@validateUrlEncoding` debe casar con escape no-hex «%GG»"
        );
        // Escape válido -> NO casa
        assert!(
            !rule.matches(&make_request_with(
                |q| q.query = Some("foo%20bar".to_string())
            )),
            "`@validateUrlEncoding` NO debe casar con escape válido «%20»"
        );
        // Sin % -> NO casa
        assert!(
            !rule.matches(&make_request_with(|q| q.query = Some("foo bar".to_string()))),
            "`@validateUrlEncoding` NO debe casar sin ningún «%»"
        );
    }

    /// 1.1 `@validateUtf8Encoding` casa con UTF-8 inválido (si testeable).
    ///
    /// NOTA: Dado que el motor entrega `&str`/`String` (UTF-8 garantizado por Rust),
    /// este test verifica la representación de bytes. Un valor UTF-8 válido con
    /// multibyte NO casa. El caso real de bytes inválidos requiere fuentes binarias
    /// futuras (D3 nota).
    #[test]
    fn test_validate_utf8_encoding_matches_on_invalid_utf8() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::Query,
            None,
            "",
            validate_utf8_encoding_operator(),
        )]);

        // UTF-8 válido (ASCII) -> NO casa
        assert!(
            !rule.matches(&make_request_with(|q| q.query = Some("hello".to_string()))),
            "`@validateUtf8Encoding` NO debe casar con ASCII válido"
        );
        // UTF-8 válido multibyte -> NO casa
        assert!(
            !rule.matches(&make_request_with(|q| q.query = Some("café".to_string()))),
            "`@validateUtf8Encoding` NO debe casar con UTF-8 multibyte válido"
        );

        // NOTA: No se puede construir un String con UTF-8 inválido en Rust seguro.
        // El validador tendría efecto real con colecciones binarias futuras.
    }

    /// 1.1 Evidencia: validador con pipeline no vacía anota el valor transformado.
    #[test]
    fn test_validator_evidence_with_non_empty_pipeline() {
        let pipeline = "lowercase";
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::Query,
            None,
            pipeline,
            validate_url_encoding_operator(),
        )]);

        let request = make_request_with(|q| q.query = Some("FOO%2XAR".to_string()));
        let outcome = rule.evaluate(&request);

        assert!(
            outcome.matched,
            "la regla debe casar (escape mal formado %2X: segundo dígito no hex)"
        );
        let evidence = outcome
            .evidence
            .expect("con pipeline no vacía debe haber evidencia");
        assert_eq!(
            evidence.get("query"),
            Some(&"foo%2xar".to_string()),
            "la evidencia debe anotar el valor transformado"
        );
    }

    /// 1.1 Colección ausente: validador es neutral (fail-open).
    #[test]
    fn test_validator_absent_collection_is_neutral() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::UserAgent,
            None,
            "",
            validate_byte_range_operator(vec![(32, 126)]),
        )]);

        let request = make_request_with(|q| q.user_agent = None);
        let outcome = rule.evaluate(&request);

        assert!(
            !outcome.matched,
            "colección ausente no casa (neutral, fail-open)"
        );
    }

    /// 1.1 Un comparador sobre `is_tor` es incoherente y no casa (defensa en profundidad).
    #[test]
    fn test_comparator_on_is_tor_is_incoherent_and_does_not_match() {
        let rule = make_rule_with_conditions(vec![Condition {
            collection: Collection::IsTor,
            key: None,
            pipeline: TransformationPipeline::default(),
            operator: gt_operator(100),
        }]);

        let tor_request = make_request_with(|q| q.is_tor = Some(true));
        assert!(
            !rule.matches(&tor_request),
            "comparador sobre `is_tor` no debe casar (incoherente)"
        );
    }

    /// 1.1 Un validador sobre `is_tor` es incoherente y no casa (defensa en profundidad).
    #[test]
    fn test_validator_on_is_tor_is_incoherent_and_does_not_match() {
        let rule = make_rule_with_conditions(vec![Condition {
            collection: Collection::IsTor,
            key: None,
            pipeline: TransformationPipeline::default(),
            operator: validate_url_encoding_operator(),
        }]);

        let tor_request = make_request_with(|q| q.is_tor = Some(true));
        assert!(
            !rule.matches(&tor_request),
            "validador sobre `is_tor` no debe casar (incoherente)"
        );
    }

    // ── F2c-2: operadores `@pm` y `@ipMatch` ──

    /// 1.2.1 `@pm` casa cuando el valor contiene **alguno** de sus patrones y no
    /// casa cuando no contiene ninguno; la comparación no distingue mayúsculas.
    #[test]
    fn test_pm_operator_matches_when_the_value_contains_any_pattern() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::UserAgent,
            None,
            "",
            pm_operator(&["curl", "wget", "nikto"]),
        )]);

        for value in ["curl/8.4.0", "Wget/1.21", "NIKTO/2.1.6"] {
            let request = make_request_with(|q| q.user_agent = Some(value.to_string()));
            assert!(
                rule.matches(&request),
                "`@pm` debe casar «{value}», que contiene uno de los patrones"
            );
        }

        let absent = make_request_with(|q| q.user_agent = Some("Mozilla/5.0".to_string()));
        assert!(
            !rule.matches(&absent),
            "`@pm` no debe casar un valor que no contiene ningún patrón"
        );
    }

    /// 1.2.2 `@ipMatch` casa con una dirección dentro de un rango, casa la
    /// dirección exacta sin máscara y **no** casa una dirección fuera de todos
    /// los rangos ni una de familia distinta ni un valor que no es una IP.
    #[test]
    fn test_ipmatch_operator_matches_an_address_inside_a_network() {
        let rule = make_rule_with_conditions(vec![string_condition(
            Collection::IpAddress,
            None,
            "",
            ip_match_operator(&["10.0.0.0/8", "192.168.1.100"]),
        )]);

        for value in ["10.1.2.3", "192.168.1.100"] {
            let request = make_request_with(|q| q.ip_address = Some(value.to_string()));
            assert!(rule.matches(&request), "`@ipMatch` debe casar «{value}»");
        }

        for value in ["11.0.0.1", "2001:db8::1", "::ffff:10.1.2.3", "no-es-una-ip"] {
            let request = make_request_with(|q| q.ip_address = Some(value.to_string()));
            assert!(
                !rule.matches(&request),
                "`@ipMatch` no debe casar «{value}»"
            );
        }
    }

    /// 1.2.3 contrato de evidencia: los dos operadores anotan el valor
    /// **transformado** bajo la clave de la colección **solo** cuando la
    /// condición casa **y** la pipeline no está vacía.
    #[test]
    fn test_pm_and_ipmatch_evidence_contract() {
        // Con pipeline no vacía y valor que casa: se anota el transformado.
        let pm = make_rule_with_conditions(vec![string_condition(
            Collection::UserAgent,
            None,
            "lowercase",
            pm_operator(&["curl"]),
        )]);
        let outcome = pm.evaluate(&make_request_with(|q| {
            q.user_agent = Some("CURL/8.4.0".to_string());
        }));
        assert!(
            outcome.matched,
            "`@pm` con `t:lowercase` debe casar «CURL/8.4.0»"
        );
        let evidence = outcome
            .evidence
            .expect("con pipeline no vacía debe haber evidencia");
        assert_eq!(
            evidence.get("user_agent").map(String::as_str),
            Some("curl/8.4.0"),
            "la evidencia anota el valor **transformado**"
        );

        // Con pipeline vacía no se anota nada.
        let ip_match = make_rule_with_conditions(vec![string_condition(
            Collection::IpAddress,
            None,
            "",
            ip_match_operator(&["10.0.0.0/8"]),
        )]);
        let outcome = ip_match.evaluate(&make_request_with(|q| {
            q.ip_address = Some("10.1.2.3".to_string());
        }));
        assert!(outcome.matched, "`@ipMatch` debe casar «10.1.2.3»");
        assert!(
            outcome.evidence.is_none(),
            "con la pipeline vacía la evidencia no se toca: {:?}",
            outcome.evidence
        );
    }

    /// 1.2.4 la colección ausente no casa con ninguno de los dos operadores y
    /// emite el `debug!` que la nombra.
    #[test]
    #[serial]
    fn test_pm_and_ipmatch_do_not_match_an_absent_collection() {
        for operator in [pm_operator(&["curl"]), ip_match_operator(&["10.0.0.0/8"])] {
            let mut rule = make_rule_with_conditions(vec![string_condition(
                Collection::UserAgent,
                None,
                "",
                operator,
            )]);
            rule.rule.id = 7777;
            rule.rule.name = "regla-pm-ausente".to_string();

            let request = make_request_with(|q| q.user_agent = None);
            let log = capture_debug(|| {
                assert!(!rule.matches(&request), "una colección ausente no casa");
            });

            assert!(
                log.contains("user_agent"),
                "el diagnóstico debe nombrar la colección; log: {log:?}"
            );
            assert!(
                log.contains("regla-pm-ausente") || log.contains("7777"),
                "el diagnóstico debe identificar la regla; log: {log:?}"
            );
        }
    }

    /// 1.3.1 `@pm` con una lista de palabras se acepta; el patrón vacío y el de
    /// solo espacios se rechazan con `InvalidInput`.
    #[test]
    fn test_compile_accepts_pm_with_a_word_list_and_rejects_an_empty_one() {
        let accepted = ConditionInput {
            collection: "user_agent".to_string(),
            key: None,
            transformations: String::new(),
            operator: Some("@pm".to_string()),
            pattern: "curl wget nikto".to_string(),
        };
        let compiled = accepted.compile(&empty_store());
        assert!(
            compiled.is_ok(),
            "`@pm` con una lista de palabras debe compilarse; error: {:?}",
            compiled.err()
        );
        let condition = compiled.expect("compilada arriba");
        assert_eq!(
            condition.operator.name(),
            "@pm",
            "el operador compilado debe ser `@pm`"
        );

        for pattern in ["", "   ", "\t"] {
            let rejected = ConditionInput {
                pattern: pattern.to_string(),
                ..accepted.clone()
            };
            let error = rejected.compile(&empty_store()).err();
            assert!(
                matches!(error, Some(AppError::InvalidInput(_))),
                "`@pm` con el patrón {pattern:?} debe rechazarse con `InvalidInput`; error: {error:?}"
            );
        }
    }

    /// 1.3.2 `@ipMatch` con direcciones y rangos se acepta; un elemento
    /// irresoluble, un elemento vacío y el patrón vacío se rechazan con
    /// `InvalidInput`.
    #[test]
    fn test_compile_accepts_ipmatch_and_rejects_unresolvable_elements() {
        let accepted = ConditionInput {
            collection: "ip_address".to_string(),
            key: None,
            transformations: String::new(),
            operator: Some("@ipMatch".to_string()),
            pattern: "10.0.0.0/8, 192.168.1.100, 2001:db8::/32".to_string(),
        };
        let compiled = accepted.compile(&empty_store());
        assert!(
            compiled.is_ok(),
            "`@ipMatch` con direcciones y rangos debe compilarse; error: {:?}",
            compiled.err()
        );
        assert_eq!(
            compiled.expect("compilada arriba").operator.name(),
            "@ipMatch",
            "el operador compilado debe ser `@ipMatch`"
        );

        for pattern in [
            "192.168.999.999",
            "10.0.0.0/8,,172.16.0.0/12",
            "",
            "10.0.0.0/8,no-es-una-ip",
        ] {
            let rejected = ConditionInput {
                pattern: pattern.to_string(),
                ..accepted.clone()
            };
            let error = rejected.compile(&empty_store()).err();
            assert!(
                matches!(error, Some(AppError::InvalidInput(_))),
                "`@ipMatch` con el patrón {pattern:?} debe rechazarse con `InvalidInput`; error: {error:?}"
            );
        }
    }

    /// 1.3.3 `@pm` y `@ipMatch` sobre la colección booleana `is_tor` se rechazan.
    #[test]
    fn test_compile_rejects_pm_and_ipmatch_on_is_tor() {
        for (operator, pattern) in [("@pm", "curl"), ("@ipMatch", "10.0.0.0/8")] {
            let input = ConditionInput {
                collection: "is_tor".to_string(),
                key: None,
                transformations: String::new(),
                operator: Some(operator.to_string()),
                pattern: pattern.to_string(),
            };
            let error = input.compile(&empty_store()).err();
            assert!(
                matches!(error, Some(AppError::InvalidInput(_))),
                "«{operator}» sobre `is_tor` debe rechazarse con `InvalidInput`; error: {error:?}"
            );
        }
    }

    /// 1.2.5 el modo simple no puede producir `@pm` ni `@ipMatch`: la proyección
    /// de los 14 campos y de la columna `is_tor` sigue dando solo `@rx` y
    /// `@truthy`.
    #[test]
    fn test_simple_mode_never_produces_pm_or_ipmatch() {
        use crate::templates::all_rule_templates;

        for template in &all_rule_templates() {
            let mut rule = make_rule(None).rule;
            rule.id = 0;
            rule.ip_address = template.ip_address.clone();
            rule.protocol = template.protocol.clone();
            rule.fqdn = template.fqdn.clone();
            rule.path = template.path.clone();
            rule.query = template.query.clone();
            rule.city_name = template.city_name.clone();
            rule.country_name = template.country_name.clone();
            rule.country_code = template.country_code.clone();
            rule.user_agent = template.user_agent.clone();
            rule.method = template.method.clone();
            rule.referer = template.referer.clone();
            rule.content_type = template.content_type.clone();
            rule.accept_language = template.accept_language.clone();
            rule.x_request_id = template.x_request_id.clone();

            let pipeline =
                TransformationPipeline::parse(&template.transformations).unwrap_or_default();
            for condition in condition::project(&rule, &pipeline) {
                assert!(
                    !matches!(
                        condition.operator,
                        Operator::Pm { .. } | Operator::IpMatch(_)
                    ),
                    "«{}»: el modo simple no puede proyectar «{}»",
                    template.name,
                    condition.operator.name()
                );
            }
        }
    }

    // ── F2c-3: validación de los 8 nuevos operadores en `ConditionInput::compile` ──

    /// 1.2 Un comparador con patrón entero se acepta.
    #[test]
    fn test_compile_accepts_comparator_with_integer_pattern() {
        for operator in ["@gt", "@ge", "@lt", "@le", "@eq"] {
            let input = ConditionInput {
                collection: "method".to_string(),
                key: None,
                transformations: String::new(),
                operator: Some(operator.to_string()),
                pattern: "100".to_string(),
            };
            let condition = input.compile(&empty_store()).unwrap_or_else(|error| {
                panic!("«{operator}» con patrón entero debe compilar: {error}")
            });
            assert_eq!(
                condition.operator.name(),
                operator,
                "el operador compilado debe ser «{operator}»"
            );
        }
    }

    /// 1.2 Un comparador con patrón no numérico se rechaza (400).
    #[test]
    fn test_compile_rejects_comparator_with_non_numeric_pattern() {
        for operator in ["@gt", "@ge", "@lt", "@le", "@eq"] {
            for pattern in ["abc", "10.5", "12abc", "+-10", "++5", "--3", ""] {
                let input = ConditionInput {
                    collection: "method".to_string(),
                    key: None,
                    transformations: String::new(),
                    operator: Some(operator.to_string()),
                    pattern: pattern.to_string(),
                };
                let error = input.compile(&empty_store()).err();
                assert!(
                    matches!(error, Some(AppError::InvalidInput(_))),
                    "«{operator}» con patrón «{pattern}» debe rechazarse con `InvalidInput`; error: {error:?}"
                );
            }
        }
    }

    /// 1.2 Un comparador con patrón que desborda i64 se rechaza (400).
    #[test]
    fn test_compile_rejects_comparator_with_overflow_pattern() {
        let overflow = (i64::MAX as u64 + 1).to_string(); // 9223372036854775808
        for operator in ["@gt", "@ge", "@lt", "@le", "@eq"] {
            let input = ConditionInput {
                collection: "method".to_string(),
                key: None,
                transformations: String::new(),
                operator: Some(operator.to_string()),
                pattern: overflow.clone(),
            };
            let error = input.compile(&empty_store()).err();
            assert!(
                matches!(error, Some(AppError::InvalidInput(_))),
                "«{operator}» con patrón que desborda i64 debe rechazarse; error: {error:?}"
            );
        }
    }

    /// 1.2 `@validateByteRange` con lista de bytes y rangos válida se acepta.
    #[test]
    fn test_compile_accepts_validate_byte_range_with_valid_pattern() {
        let input = ConditionInput {
            collection: "method".to_string(),
            key: None,
            transformations: String::new(),
            operator: Some("@validateByteRange".to_string()),
            pattern: "10,13,32-126".to_string(),
        };
        let condition = input
            .compile(&empty_store())
            .expect("`@validateByteRange` con patrón válido debe compilar");
        assert_eq!(
            condition.operator.name(),
            "@validateByteRange",
            "el operador compilado debe ser `@validateByteRange`"
        );
    }

    /// 1.2 `@validateByteRange` con token mal formado se rechaza (400).
    #[test]
    fn test_compile_rejects_validate_byte_range_with_malformed_token() {
        for pattern in ["10,300-400", "10,,13", "10-", "-10", "abc", "10-5-3"] {
            let input = ConditionInput {
                collection: "method".to_string(),
                key: None,
                transformations: String::new(),
                operator: Some("@validateByteRange".to_string()),
                pattern: pattern.to_string(),
            };
            let error = input.compile(&empty_store()).err();
            assert!(
                matches!(error, Some(AppError::InvalidInput(_))),
                "`@validateByteRange` con token mal formado «{pattern}» debe rechazarse; error: {error:?}"
            );
        }
    }

    /// 1.2 `@validateByteRange` con min > max se rechaza (400).
    #[test]
    fn test_compile_rejects_validate_byte_range_with_min_greater_than_max() {
        let input = ConditionInput {
            collection: "method".to_string(),
            key: None,
            transformations: String::new(),
            operator: Some("@validateByteRange".to_string()),
            pattern: "200-100".to_string(),
        };
        let error = input.compile(&empty_store()).err();
        assert!(
            matches!(error, Some(AppError::InvalidInput(_))),
            "`@validateByteRange` con min > max debe rechazarse; error: {error:?}"
        );
    }

    /// 1.2 `@validateByteRange` con valores fuera de 0-255 se rechaza (400).
    #[test]
    fn test_compile_rejects_validate_byte_range_with_out_of_bounds_values() {
        for pattern in ["256", "300-400", "-1", "10-256"] {
            let input = ConditionInput {
                collection: "method".to_string(),
                key: None,
                transformations: String::new(),
                operator: Some("@validateByteRange".to_string()),
                pattern: pattern.to_string(),
            };
            let error = input.compile(&empty_store()).err();
            assert!(
                matches!(error, Some(AppError::InvalidInput(_))),
                "`@validateByteRange` con valor fuera de 0-255 «{pattern}» debe rechazarse; error: {error:?}"
            );
        }
    }

    /// 1.2 `@validateByteRange` con lista vacía se rechaza (400).
    #[test]
    fn test_compile_rejects_validate_byte_range_with_empty_pattern() {
        let input = ConditionInput {
            collection: "method".to_string(),
            key: None,
            transformations: String::new(),
            operator: Some("@validateByteRange".to_string()),
            pattern: String::new(),
        };
        let error = input.compile(&empty_store()).err();
        assert!(
            matches!(error, Some(AppError::InvalidInput(_))),
            "`@validateByteRange` con patrón vacío debe rechazarse; error: {error:?}"
        );
    }

    /// 1.2 `@validateUrlEncoding` y `@validateUtf8Encoding` con patrón vacío se aceptan.
    #[test]
    fn test_compile_accepts_encoding_validators_with_empty_pattern() {
        for operator in ["@validateUrlEncoding", "@validateUtf8Encoding"] {
            let input = ConditionInput {
                collection: "query".to_string(),
                key: None,
                transformations: String::new(),
                operator: Some(operator.to_string()),
                pattern: String::new(),
            };
            let condition = input.compile(&empty_store()).unwrap_or_else(|error| {
                panic!("«{operator}» con patrón vacío debe compilar: {error}")
            });
            assert_eq!(
                condition.operator.name(),
                operator,
                "el operador compilado debe ser «{operator}»"
            );
        }
    }

    /// 1.2 `@validateUrlEncoding` y `@validateUtf8Encoding` con patrón no vacío se rechazan (400).
    #[test]
    fn test_compile_rejects_encoding_validators_with_non_empty_pattern() {
        for operator in ["@validateUrlEncoding", "@validateUtf8Encoding"] {
            let input = ConditionInput {
                collection: "query".to_string(),
                key: None,
                transformations: String::new(),
                operator: Some(operator.to_string()),
                pattern: "x".to_string(),
            };
            let error = input.compile(&empty_store()).err();
            assert!(
                matches!(error, Some(AppError::InvalidInput(_))),
                "«{operator}» con patrón no vacío debe rechazarse; error: {error:?}"
            );
        }
    }

    /// 1.2 Cualquiera de los 8 operadores nuevos sobre `is_tor` se rechaza (400).
    #[test]
    fn test_compile_rejects_new_operators_on_is_tor() {
        let operators = [
            ("@gt", "100"),
            ("@ge", "100"),
            ("@lt", "100"),
            ("@le", "100"),
            ("@eq", "100"),
            ("@validateByteRange", "32-126"),
            ("@validateUrlEncoding", ""),
            ("@validateUtf8Encoding", ""),
        ];
        for (operator, pattern) in operators {
            let input = ConditionInput {
                collection: "is_tor".to_string(),
                key: None,
                transformations: String::new(),
                operator: Some(operator.to_string()),
                pattern: pattern.to_string(),
            };
            let error = input.compile(&empty_store()).err();
            assert!(
                matches!(error, Some(AppError::InvalidInput(_))),
                "«{operator}» sobre `is_tor` debe rechazarse con `InvalidInput`; error: {error:?}"
            );
        }
    }

    /// 1.4 El modo simple no produce ninguno de los 8 operadores nuevos: solo `@rx` y `@truthy`.
    #[test]
    fn test_simple_mode_never_produces_new_operators() {
        use crate::templates::all_rule_templates;

        for template in &all_rule_templates() {
            let mut rule = make_rule(None).rule;
            rule.id = 0;
            rule.ip_address = template.ip_address.clone();
            rule.protocol = template.protocol.clone();
            rule.fqdn = template.fqdn.clone();
            rule.path = template.path.clone();
            rule.query = template.query.clone();
            rule.city_name = template.city_name.clone();
            rule.country_name = template.country_name.clone();
            rule.country_code = template.country_code.clone();
            rule.user_agent = template.user_agent.clone();
            rule.method = template.method.clone();
            rule.referer = template.referer.clone();
            rule.content_type = template.content_type.clone();
            rule.accept_language = template.accept_language.clone();
            rule.x_request_id = template.x_request_id.clone();

            let pipeline =
                TransformationPipeline::parse(&template.transformations).unwrap_or_default();
            for condition in condition::project(&rule, &pipeline) {
                assert!(
                    matches!(condition.operator, Operator::Rx(_) | Operator::Truthy),
                    "«{}»: el modo simple solo puede proyectar `@rx` o `@truthy` —ni comparadores ni validadores—, no «{}»",
                    template.name,
                    condition.operator.name()
                );
            }
        }
    }

    /// Escenario (rule-matching/spec): «`@ipMatch` no casa un valor que no es una
    /// dirección». El diagnóstico debe nombrar la colección **y el valor
    /// descartado** —es el cambio de comportamiento frente al regex, que casaba
    /// valores como `192.168.999.999`—.
    #[test]
    #[serial]
    fn test_ipmatch_non_ip_value_emits_debug_naming_the_value() {
        let mut rule = make_rule_with_conditions(vec![string_condition(
            Collection::IpAddress,
            None,
            "",
            ip_match_operator(&["192.168.0.0/16"]),
        )]);
        rule.rule.id = 5150;
        rule.rule.name = "regla-ipmatch-valor".to_string();

        let request = make_request_with(|q| q.ip_address = Some("192.168.999.999".to_string()));
        let log = capture_debug(|| {
            assert!(
                !rule.matches(&request),
                "«192.168.999.999» no es una dirección IP resoluble: no debe casar"
            );
        });

        assert!(
            log.contains("ip_address"),
            "el diagnóstico debe nombrar la colección; log: {log:?}"
        );
        assert!(
            log.contains("192.168.999.999"),
            "el diagnóstico debe nombrar el valor descartado; log: {log:?}"
        );
    }
}
