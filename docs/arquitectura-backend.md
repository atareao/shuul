# Backend de shuul: arquitectura y contratos internos

> Contenido extraído **literalmente** de `AGENTS.md`. Fuentes normativas en `openspec/specs/`
> (`journald-reader`, `rule-matching`, `waf-pipeline`, `tor-filter`, `rules`). Referencia que se lee
> antes de tocar `backend/src/`.

### Pipelines

Shuul opera **dos pipelines** sobre un mismo conjunto de reglas:

| Pipeline | Endpoint/Fuente | Rol | Comportamiento |
|---|---|---|---|
| **WAF** | `ANY /api/v1/shuul` | ForwardAuth — interceptar, matchear, allow/deny | Primera regla que matchea gana (break por weight ASC) |
| **Jail** | `JournaldReader` (background; API de Docker o gatewayd) + `POST /api/v1/report` (HTTP) | Rate limiter post-factum (fail2ban-style) | TODAS las reglas que matchean cuentan |

#### Flujo completo

```mermaid
flowchart TD
  R["Request"] --> W["WAF rules (first match wins, weight ASC)"]
  W -->|"allow"| A1["200 OK (sin ban check)"]
  W -->|"deny"| D1["403 FORBIDDEN"]
  W -->|"no match"| B{"IP baneada?"}
  B -->|"sí"| D2["403 FORBIDDEN"]
  B -->|"no"| A2["200 OK"]
  A1 --> BE["Backend responde"]
  A2 --> BE
  BE --> LOG["Traefik accessLog JSON en stdout"]
  LOG --> RD["JournaldReader (background task)"]
  RD -->|"API de Docker"| DK["GET /v1.44/containers/.../logs?follow"]
  RD -->|"gatewayd"| GW["GET /entries?follow"]
  DK --> JP["run_jail_pipeline (Jail rules, ALL match)"]
  GW --> JP
  JP --> LM["rate limit, ban si excede"]
```

Ambos caminos (el reader de journald y el endpoint HTTP) llaman a la **misma** función
`run_jail_pipeline(app_state, payload)` en `http/report.rs`.

#### JournaldReader — transporte

`backend/src/journald_reader.rs` habla HTTP/1.1 con `hyper`
(`client::conn::http1`), que es genérico sobre `AsyncRead + AsyncWrite`. El mismo
cliente sirve para **cuatro** transportes repartidos en **dos backends**:

- la **API de Docker**, por socket Unix `AF_UNIX` o por TCP contra un proxy;
- **`systemd-journal-gatewayd`**, por socket Unix `AF_UNIX` o por TCP.

El backend y el transporte se eligen por variable de entorno; no hay dos
implementaciones de la petición ni del parseo.

| Backend | Transporte | Cuándo | Variable |
|---|---|---|---|
| **API de Docker** | Socket Unix (`AF_UNIX`) | Sin proxy. Solo si aceptas montar el socket de Docker (equivale a root en el host). Motor y Shuul en el mismo host | `SHUUL_DOCKER_SOCKET` |
| **API de Docker** | TCP (proxy) | **Recomendado.** Un `docker-socket-proxy` delante del socket, en red interna. No exige permisos del host | `SHUUL_DOCKER_URL` |
| **gatewayd** | Socket Unix (`AF_UNIX`) | Backend de menor prioridad: sólo si mantienes gatewayd. Sin puerto, sin regla de firewall | `SHUUL_JOURNALD_SOCKET` |
| **gatewayd** | TCP | Sólo para un gatewayd en otra máquina o cuando no se puede montar el socket | `SHUUL_JOURNALD_URL` |

Las dos URL base TCP (`SHUUL_DOCKER_URL` y `SHUUL_JOURNALD_URL`) aceptan
`tcp://` como **sinónimo** de `http://`: es un alias del mismo transporte —misma
autoridad y misma petición, no una variante— y `endpoint_display()` normaliza
siempre al esquema efectivo (`http`).

**Precedencia completa** (primer valor definido y no vacío gana; un valor en
blanco equivale a no definido):

`SHUUL_DOCKER_SOCKET` → `SHUUL_DOCKER_URL` → `SHUUL_JOURNALD_SOCKET` →
`SHUUL_JOURNALD_URL` → `http://localhost:19531`.

Dentro de cada backend el socket gana a su URL y se emite un `warn!` nombrando la
URL ignorada. El backend de más prioridad gana sin llegar a evaluar las variables
de los otros como transporte.

- **Contenedor (D1):** `SHUUL_DOCKER_CONTAINER` → si falta o está en blanco,
  `SHUUL_JOURNALD_CONTAINER` → si también falta, `traefik`. El fallback hace que quien
  ya apuntaba al contenedor correcto con la variable de journald siga apuntando al
  mismo contenedor al cambiar de backend.
- **Petición — gatewayd:** `GET /entries?follow&CONTAINER_NAME={container}` en **forma
  origen** (`path?query`) más cabecera `Host`, `Accept: application/json` y un `Range` de
  reanudación (`entries=<cursor>:…`) tras una reconexión. El filtrado por contenedor lo
  delega el servidor (`KEY=match`). El `Range` es sólo una **pista**: la corrección no
  depende de él.
- **Petición — API de Docker:**
  `GET /v1.44/containers/{container}/logs?follow=1&stdout=1&stderr=1&tail=0&timestamps=1&since={epoch}`
  más `Host` y `Accept: application/json`. **Nunca** se envían `Upgrade` ni
  `Connection: Upgrade`: con esas cabeceras el motor contesta `101 UPGRADED` en lugar de
  servir el stream (sin ellas, `200 OK` con `application/vnd.docker.raw-stream`). La
  versión `v1.44` frente a un motor 1.50 es deliberada: el motor negocia hacia abajo, así
  que la misma imagen vale para motores más antiguos. El filtrado por contenedor lo delega
  el servidor por el segmento `{container}` del path; con socket la cabecera `Host` vale
  `docker`, con TCP es la autoridad del endpoint. El path y la query son idénticos en los
  dos transportes.
- **Parser y asunción de TTY:** el motor multiplexa el stream en **frames** de 8 bytes
  (byte de stream, 3 de relleno, longitud big-endian de 4) **sólo** en contenedores sin
  TTY. El parser es **incremental** —mantiene el estado entre chunks—: un frame partido
  entre dos chunks se decodifica al completarse y un chunk con varios frames los decodifica
  todos. `stdout` va al pipeline; `stderr` se descarta a nivel `debug`. Un identificador de
  stream fuera de `{0,1,2}` —un JSON crudo empieza por `{`— **descarta la conexión** con un
  warning que **nombra** la causa probable (un contenedor con TTY), de modo que el síntoma
  deja de ser una avería muda. **`tty: true` está prohibido** en el contenedor de Traefik.
- **`timestamps=1`** hace que cada carga llegue como `<instante RFC3339Nano> <línea JSON>`:
  el lector extrae el instante, descarta el prefijo y entrega el resto a
  `parse_traefik_access_log` sin cambiar el parseo de la línea. El camino de Docker va
  **directo** a esa función: **no** pasa por `extract_report_payload` ni por
  `is_traefik_entry`, que **exigen el campo `CONTAINER_NAME`** —que las cargas del stream no
  traen— y descartarían el **100 %** de las líneas en silencio.
- **Campos del `ReportPayload` y lo que el transporte no puede aportar:** el lector mapea 14
  campos; **cinco** dependen de que Traefik emita las claves de cabecera del access log
  (`request_User-Agent` → `user_agent`, `request_Referer` → `referer`,
  `request_Content-Type` → `content_type`, `request_Accept-Language` → `accept_language`,
  `request_X-Request-Id` → `x_request_id`). Traefik **no** las emite por defecto
  (`accessLog.fields.headers.defaultMode: drop`), así que en una configuración por defecto
  llegan **siempre** vacías. **Ningún backend las inventa**: la API de Docker y gatewayd
  transportan el mismo JSON, así que la disponibilidad depende del **origen**
  (`accessLog.fields.headers.names` del `traefik.yml`, que vive **fuera** de este
  repositorio), no del transporte. Cuando la clave falta, el mapeo resuelve el campo a
  `None` **sin descartar la línea** (un access log sin `request_*` sigue siendo válido).
  Desde `missing-header-fields`, una regla que **restrinja** uno de esos campos y reciba
  `None` **no casa** —antes casaba por ausencia— y el matcher lo registra con un `debug!`
  que nombra el campo y la regla (`RUST_LOG=backend=debug`). El mismo contrato vale para
  `country_code` cuando el GeoIP no resuelve la IP. Ver `SELF-HOSTING.md` §2.15.
- **Corte por intento de conexión:** cada intento fija su corte en el instante en que
  empieza (µs) y sólo se entrega al pipeline lo **estrictamente posterior**. `since` es el
  **filtro grueso del servidor** —granularidad de segundo— y una mera **pista**, con el
  mismo papel que el `Range` de gatewayd; la corrección la da la comparación **exacta** con
  el instante que precede a cada carga. Lo escrito mientras shuul estaba caído —o entre dos
  intentos— **no** cuenta para el rate limiting: `RateLimiter::record()` sella con
  `Instant::now()`, así que reproducir el histórico al arrancar banearía IPs con historial
  de escaneo. Es un fail-open **deliberado**, idéntico al de journald; el WAF sigue
  protegiendo porque es síncrono y no depende de este transporte.
- **Limitación de reloj (heredada de journald, `journald_reader.rs:40-43`):** la
  comparación asume que el emisor y Shuul comparten reloj. Con el daemon en la **misma
  máquina** —los modos A y B, mismo-host por definición— se cumple; un daemon de Docker en
  **otra** máquina queda **fuera del contrato** (emisor atrasado → tráfico legítimo
  descartado en silencio; emisor adelantado → replay del backlog proporcional al desfase).
- **Descarte y dedupe:** gatewayd descarta por `__REALTIME_TIMESTAMP` y, tras reconectar,
  por `__CURSOR` (evita reprocesar la entrada de la reanudación); Docker descarta por el
  instante de la carga. Un descarte es silencioso a nivel `INFO` (a lo sumo `DEBUG`) y no
  cuenta como error. En Docker el descarte **no** se basa en el contenido de la línea: dos
  peticiones reales pueden compartir IP, path, status y segundo.
- **`endpoint_display()`** produce el endpoint de la línea de arranque, con un formato por
  backend: `unix:/run/systemd/journal/gatewayd.sock` o `unix:/var/run/docker.sock` para los
  sockets, y `scheme://host:port` para TCP. El backend de Docker añade el contenedor entre
  paréntesis: `docker:unix:/var/run/docker.sock (traefik)` o
  `docker:http://docker-socket-proxy:2375 (traefik)`. En TCP el **path base** de la URL se
  ignora (se avisa con un `warn!`): el endpoint efectivo es siempre `scheme://host:port`.
- **Fail-open:** si el backend no está disponible se emite un `warn!` que **nombra el
  backend y el endpoint** —`journald gateway not available` o `docker api not available`—
  y se reintenta cada 30 s. El WAF nunca se ve afectado.
- **Compatibilidad:** `SHUUL_JOURNALD_*` sigue funcionando con la misma semántica, así que
  el rollback es cambiar variables de entorno, no volver a una imagen anterior. journald se
  **mantiene** como backend de menor prioridad; **no** se retira.
- El contenedor ve el socket de gatewayd porque `compose.yml` monta el **directorio**
  `/run/systemd/journal:/run/systemd/journal:ro` (un bind de fichero se queda atado a un
  inodo muerto cuando systemd recrea el socket). En el modo A de Docker se monta
  `/var/run/docker.sock` y se añade el grupo del socket; ver la sección de Docker más abajo.

#### WAF (`shuul.rs`)

- **No evalúa rate limits.** Solo matching + allow/deny.
- **Pipeline:** WAF rules (first match wins) → Ban check (si no hay match).
- Primera regla que matchea (por weight ASC) gana. `break` tras encontrar una.
- `mode = "off"` → skip. `mode = "log_only"` → allow=true. `mode = "enforce"` → apply allow/deny.
- Si una WAF rule matchea con `allow=true` → 200 OK inmediato (no se evalúa ban).
- Si ninguna WAF rule matchea → se comprueba si la IP está baneada → 403 si sí, 200 si no.
- No hay concepto de `store` — ya no persiste requests individuales.
- **No existen** entidades Whitelist ni Blacklist separadas. Su función se cubre con WAF rules de peso bajo.

#### Jail (`report.rs`)

- **Único pipeline que evalúa rate limits.**
- Itera TODAS las reglas (sin break). Cada regla con `rate_limit_profile_id` es un "jail" independiente.
- Para cada match: carga perfil desde DB, si `status_code ∈ fail_codes` → `record()` + ban si excede.
- Fire-and-forget: siempre devuelve 200 OK.
- Recibe `ReportPayload` desde el plugin de Traefik (legacy) o desde el `JournaldReader` (API de Docker o gatewayd); ambos caminos convergen en `run_jail_pipeline`.
- **El peso de una regla de Jail es siempre 0.** El pipeline de Jail itera **todas** las reglas que casan, sin `break`: su orden no decide nada, así que un peso distinto de 0 sería una elección sin efecto que la interfaz, además, oculta. El catálogo declara 0 para las **18** plantillas de Jail (`templates.rs`); la API impone 0 al **crear, editar e importar** una regla con `pipeline: "jail"` (helper único `models::normalized_weight`); y la migración `20261023000000_normalize_jail_rule_weight.up.sql` normaliza a 0 lo ya almacenado. **El WAF no se ve afectado** porque salta las reglas jail-only (`shuul.rs`), y allí el peso sí decide (`first match wins` por `weight ASC`).
- **La lista de reglas desempata por `rules.id`.** `read_paged` ordena por el criterio pedido y desempata por `rules.id ASC`, para que dos consultas con pesos repetidos devuelvan **el mismo** orden y la paginación con `LIMIT ? OFFSET ?` no repita ni pierda filas empatadas. **No** se aplica al `ORDER BY weight ASC` que carga las reglas del WAF: el orden de evaluación se queda como estaba.

### CacheRule

`CacheRule` en `backend/src/models/rule.rs` envuelve una `Rule` con un **conjunto ordenado de condiciones** (`Vec<Condition>`). En producción ese conjunto se **lee** de la tabla `rule_conditions` —la fuente persistida del matcheo—; la proyección desde los 14 campos es la que usa la **escritura** para poblar esa tabla. **No tiene** `CachedRateLimit` ni campo `rate_limit`. Ya **no** guarda un `Option<Regex>` por filtro ni una pipeline propia: la pipeline de transformaciones viaja **dentro de cada condición**.

#### La IR de condiciones (`models/condition.rs`)

- `Collection` — **20 variantes**: las 14 colecciones de campo (`ip_address` … `x_request_id`) más las cinco de F2b-2a — `RequestCookies`, `RequestHeaders` y `ArgsGet` (con clave) y `RequestBasename` y `RequestExtension` (sin clave) — y `IsTor` (booleana, sin clave) de F2b-3. `Collection::ALL` sigue siendo **las 14**: es la lista de la representación simple y del orden histórico, no el catálogo completo. Cada variante tiene `field_name()` (la clave de la evidencia), `from_field_name()` (el inverso, que usa la lectura), `requires_key()` (verdadero solo para las tres con clave) y `request_value(request, key)`.
- `Operator` — **dieciocho** variantes. `Rx(Regex)` es la histórica y el valor por defecto de la autoría avanzada; `Truthy` es el operador booleano de F2b-3, **exclusivo** de la colección `is_tor`; y desde F2c-1 (`waf-string-operators`) se suman los **seis operadores de cadena** de Coraza — `Contains`, `Streq`, `BeginsWith`, `EndsWith`, `Within` y `UnconditionalMatch` —, que guardan su patrón como un **dato** (una cadena, nunca un regex compilado) y comparan el valor **ya transformado por la pipeline** (nunca el patrón); y desde F2c-2 (`waf-pm-and-ipmatch-operators`) se suman `Pm` e `IpMatch`, que **no** guardan el patrón como cadena plana: `Pm` conserva `patterns` junto al autómata Aho-Corasick —que no los expone— e `IpMatch` conserva las redes parseadas (`Vec<IpNetwork>`); y desde F2c-3 (`waf-comparison-and-validation-operators`) se suman los **cinco comparadores** numéricos — `Gt(i64)`, `Ge(i64)`, `Lt(i64)`, `Le(i64)` y `Eq(i64)`, con el umbral ya resuelto — y los **tres validadores** de formato — `ValidateByteRange(Vec<(u8, u8)>)` y las variantes sin estado `ValidateUrlEncoding`/`ValidateUtf8Encoding`, como `Truthy`. La grafía canónica de cada variante —la que se persiste en la columna `operator` de `rule_conditions` y se serializa en la API— la da `name()`: `@rx`, `@truthy`, `@contains`, `@streq`, `@beginsWith`, `@endsWith`, `@within`, `@pm`, `@ipMatch`, `@unconditionalMatch`, `@gt`, `@ge`, `@lt`, `@le`, `@eq`, `@validateByteRange`, `@validateUrlEncoding` y `@validateUtf8Encoding`. Semántica de los seis de cadena:
  - `@contains` — el valor **contiene** el patrón, distingue mayúsculas;
  - `@streq` — el valor es **exactamente igual** al patrón, distingue mayúsculas;
  - `@beginsWith` — el valor **empieza por** el patrón;
  - `@endsWith` — el valor **termina por** el patrón;
  - `@within` — el **valor** (aguja) es igual a **alguno** de los elementos del **patrón** (pajar: lista separada por **comas**, elementos **recortados** de espacios). Es el **inverso** de `@contains`. **Un elemento vacío tras el recorte anula la condición entera** —una coma suelta como `GET,,POST` **no** es un comodín: la condición no casa, sea cual sea el valor—; es la regla conservadora del escenario normativo de la spec de `rule-matching`, y la lectura es **deliberada** (la alternativa «por elemento» también casaría `GET` con `GET,,POST`, pero no es la spec);
  - `@unconditionalMatch` — casa **siempre que la colección esté presente**, sea cual sea su valor; exige **patrón vacío**. **No casa con la colección ausente** (fail-open, D2): el brazo de la colección ausente precede al operador, así que esta variante nunca se evalúa sin valor y emite su `debug!`. Es una divergencia **deliberada** con Coraza.
  - `@pm` — casa si el valor **contiene alguno de los elementos del patrón** (lista separada por **espacios**; los elementos que quedan vacíos al partir se **descartan**); el matcheo es **insensible a mayúsculas** (ASCII). Usa **Aho-Corasick** (`aho-corasick`, dependencia directa): el autómata se construye **una sola vez**, al compilar la condición (validación de la escritura o carga de la caché), **nunca por petición**;
  - `@ipMatch` — casa si el valor **es una dirección IP dentro de alguna de las redes del patrón** (lista separada por **comas** de direcciones y rangos CIDR; cada elemento **recortado**; máscara completa implícita en las direcciones desnudas —`192.168.1.100` significa `192.168.1.100/32`). Un valor **no resoluble como IP no casa** y emite su `debug!` (`ipnetwork`, dependencia directa).
  - **Comparadores numéricos** (`@gt`, `@ge`, `@lt`, `@le`, `@eq`) — D2: el patrón se parsea **estrictamente** a `i64` (espacios recortados, signo opcional, solo dígitos) al compilar, y su patrón canónico es `i64::to_string()` (` 100 `→`100`, `+5`→`5`, `-0`→`0`, round-trip estable). En el matcheo, el valor transformado se parsea con la **misma** regla estricta; un valor **no numérico no casa** y emite su `debug!` (fail-safe). La comparación es **entera** (`i64`), nunca lexicográfica ni flotante: `@eq` compara como número (`010 == 10`) y convive con `@streq` (cadena: `010 ≠ 10`). Divergencia **deliberada** con el `atoi` de Coraza, que coacciona la basura a `0`;
  - **Validadores de formato** (`@validateByteRange`, `@validateUrlEncoding`, `@validateUtf8Encoding`) — D3: son **detectores de violación**, casan cuando el valor **trae el defecto**. `@validateByteRange(Vec<(u8, u8)>)` casa si **algún byte** del valor cae fuera de los rangos `[min, max]` permitidos (patrón: tokens `n` o `min-max` separados por comas, `0 ≤ min ≤ max ≤ 255`, espacios alrededor de las comas tolerados y canonizados sin ellos). `@validateUrlEncoding` y `@validateUtf8Encoding` son variantes **sin estado** (patrón **vacío** obligatorio, como `Truthy`): la primera casa si hay un `%` no seguido de **exactamente dos** dígitos hexadecimales; la segunda casa si los bytes del valor no son UTF-8 válido —limitación conocida: hoy los valores son `str` (UTF-8 garantizado), así que nunca casa por construcción; su efecto real llegará con colecciones binarias.
  `Operator::pattern(&self) -> Cow<'_, str>` es el **patrón canónico**: el dato único que la persistencia escribe y la representación devuelve. Es **prestado** para `@rx` (el fuente del regex) y para los cuatro de cadena que lo guardan tal cual; **construido** para `@within` (los elementos ya recortados unidos por coma **sin espacios**, de modo que `"GET, POST"` y `"GET ,POST"` canonizan ambos a `"GET,POST"`), `@pm` (los elementos partidos por espacios unidos por **un** espacio —`"curl  wget"` canoniza a `"curl wget"`—) e `@ipMatch` (las redes CIDR recortadas unidas por coma **sin espacios** —`"10.0.0.0/8, 1.2.3.4"` canoniza a `"10.0.0.0/8,1.2.3.4/32"`—); el **entero decimal canónico** (`i64::to_string()`) para los cinco comparadores, construido igualmente; la **lista de bytes y rangos recortada unida por coma sin espacios** para `@validateByteRange` (de modo que `"10, 13, 32-126"` canoniza a `"10,13,32-126"`); y la **cadena vacía** para `@truthy`, `@unconditionalMatch`, `@validateUrlEncoding` y `@validateUtf8Encoding`, que no lo llevan. El round-trip es **estable** —persistir lo leído y releerlo da lo mismo—, no necesariamente byte-idéntico al original.
- `Condition { collection, key, pipeline, operator }` — una condición ya compilada. `key` es `Option<String>`: el nombre de la cookie, la cabecera o el argumento para las tres colecciones con clave, y `None` para el resto. **No** vive en `Collection`, que es `Copy`. La colección `IsTor` lleva por contrato la pipeline **vacía** (un booleano no se transforma) y **no** anota evidencia: la forma del evento de auditoría no cambia.
- `ConditionInput { collection, key, transformations, operator, pattern }` — la forma serializable de una condición para la API; `NewRule` y `UpdateRule` la aceptan en su campo `conditions`. `ConditionInput::compile()` es la **validación única**, compartida por crear, editar e importar, y compila la condición a `Condition`: colección conocida, clave obligatoria exactamente cuando la colección la exige y prohibida cuando no, `operator` ausente o uno de los **dieciocho** nombres canónicos, patrón compilable y transformaciones resolubles. El contrato del operador es: ausente o `@rx` con patrón **no vacío** y compilable; los **seis operadores de cadena** con patrón **no vacío**; `@unconditionalMatch` con patrón **vacío**; `@truthy` **exclusivo** de `is_tor` —patrón vacío, sin clave y sin transformaciones—; y un **operador de cadena sobre `is_tor` rechazado**; `@pm` exige **al menos un elemento** tras partir por espacios y descartar los vacíos, `@ipMatch` exige que cada elemento, recortado, **parsee como dirección o rango CIDR**, y los dos son **rechazados sobre `is_tor`**. Los **cinco comparadores** exigen un patrón que sea un **entero decimal** resoluble —espacios recortados, signo opcional y solo dígitos—, con el desbordamiento de `i64` **rechazado** (400; Coraza empata por dígitos). `@validateByteRange` exige una lista separada por comas de bytes o rangos `min-max` con `0 ≤ min ≤ max ≤ 255` y **al menos un** token; `@validateUrlEncoding` y `@validateUtf8Encoding` exigen patrón **vacío**; y un comparador o validador sobre `is_tor` se **rechaza** igual que los de cadena y `@pm`/`@ipMatch`. Todo rechazo es `AppError::InvalidInput` (400) y la regla no se almacena.
- `project(rule, pipeline) -> Vec<Condition>` — proyecta a condiciones los campos que la regla restringe. Un patrón **ausente**, **vacío** o **no compilable** **no** proyecta ninguna condición. `is_tor == Some(true)` proyecta **al final** una condición `is_tor`/`@truthy`; `Some(false)` y `None` **no** proyectan nada (neutrales). Lo usan la **escritura** (`Rule::write_conditions`) para poblar `rule_conditions` en **modo simple** y el constructor en memoria (`CacheRule::from_rule`); la **lectura** de producción (`Rule::read_conditions`) reconstruye la IR desde la tabla.

#### Filtros disponibles (20)

```rust
// 14 de campo (Collection::ALL)
ip_address, protocol, fqdn, path, query,
city_name, country_name, country_code,
user_agent, method, referer, content_type,
accept_language, x_request_id
// 5 de F2b-2a (las tres primeras, con clave entre corchetes)
request_cookies[clave], request_headers[clave], args_get[clave],
request_basename, request_extension
// 1 de F2b-3 (booleana, sin clave, fuera de Collection::ALL)
is_tor
```

#### Modo simple frente a modo avanzado

El **modo** lo decide la presencia del campo `conditions` en la escritura, sin columna que lo marque:

- `conditions` **ausente o nula** → **modo simple**: el conjunto se proyecta desde los 14 campos con `project()`, como hasta ahora.
- `conditions` **presente** (aunque sea la lista vacía) → **modo avanzado**: la lista **es** el conjunto persistido, y los 14 campos se almacenan tal cual vengan sin participar del matcheo.

La lectura siempre devuelve las condiciones: el cliente reconstruye el modo a partir de su presencia. La representación de una regla (crear, editar, leer, listar y exportar) **incluye** `conditions`; en el listado y la exportación se cargan **por lote** con una sola consulta `WHERE rule_id IN (…)` (`Rule::read_conditions_batch`), nunca una por regla.

La columna `operator` de `rule_conditions` admite los **dieciocho** nombres canónicos (`@rx`, `@truthy`, los seis de cadena, `@pm`/`@ipMatch` y los ocho de F2c-3): se escribe y se lee tal cual, y una fila **irresoluble** se **descarta** en la lectura con un diagnóstico que la nombra (fallo seguro). El backfill `20261026000000_project_is_tor_into_rule_conditions.up.sql` da a las reglas con `is_tor = 1` su fila `is_tor`/`@truthy`, porque la tabla es la fuente única del matcheo y sin él esas reglas perderían su condición Tor al arrancar; la migración es idempotente (`WHERE NOT EXISTS`).

#### Lógica de `evaluate()`

`evaluate()` recorre el conjunto de condiciones **en orden y en AND con cortocircuito**: la primera que no casa detiene la evaluación y `matched` es `false`. Una regla **sin** condiciones es **neutral**: casa. El contrato de cada condición es el de los tres brazos históricos:

- colección restringida y **presente** → la pipeline se aplica **al valor de la petición** —nunca al patrón, que se usa tal como se compiló— y el operador decide sobre el resultado; si casa y la pipeline no está vacía, el valor **transformado** queda en la evidencia bajo la clave de la colección;
- colección restringida y **ausente** → la condición **no** se cumple y se emite un `debug!` que nombra la colección, la clave y la regla;
- colección que la regla **no** restringe → **no** genera condición: es neutral.

Para las tres colecciones con clave, el valor se resuelve por el nombre: `request_value(request, key)` busca la cookie, la cabecera (el nombre normalizado a minúsculas) o el argumento del query. La clave de la evidencia es entonces la **clave compuesta** `colección[clave]` (`request_cookies[PHPSESSID]`), que distingue dos condiciones de la misma colección con claves distintas; las 14 de campo y `request_basename`/`request_extension` conservan su nombre simple.

La colección booleana `is_tor` no es una cadena: su operador es siempre `@truthy` y la condición se cumple **si y solo si** el booleano de la petición es exactamente `true`. `Some(false)` y ausente (`None`, cuando la lista de salidas Tor aún no ha cargado o la IP no parsea) **no** cumplen —fail-open— y emiten un `debug!` que nombra la colección y la regla. Su pipeline es **vacía** por contrato y **no** anota evidencia: la forma del evento de auditoría no cambia.

Una fila de `rule_conditions` **irresoluble** en la lectura se **descarta** con un diagnóstico que la nombra: colección desconocida, patrón que no compila, transformaciones que no se pueden leer, colección con clave sin clave, operador **desconocido**, patrón **vacío** en un operador que lo exige, patrón **no vacío** en `@unconditionalMatch`, `@truthy` **fuera de** `is_tor`, `is_tor` con un operador distinto de `@truthy`, , `@pm` **sin ningún elemento**, `@ipMatch` **con un elemento que no parsea**, un comparador con **patrón no entero**, un token de `@validateByteRange` **mal formado o fuera de 0-255**, `@validateUrlEncoding`/`@validateUtf8Encoding` con **patrón no vacío**, u operador de cadena, `@pm`, `@ipMatch`, comparador o validador **sobre `is_tor`**. Descartar en vez de aplicar mal es el **fallo seguro** del rollback a una imagen anterior (`openspec/changes/waf-collections/design.md`).

F2b-3 **retiró** el predicado `check_tor` de `CacheRule::evaluate` y el campo `CacheRule.is_tor`: el chequeo de Tor es ahora **una condición más** del conjunto (`is_tor`/`@truthy`), proyectada desde la columna `is_tor` en modo simple. En **modo avanzado** la columna `is_tor` deja de participar fuera del conjunto, conforme al requisito de `rule-matching`.

### Base de datos — SQLite

Shuul usa **SQLite** (NO PostgreSQL). Puntos clave:

- Single file, zero administration.
- Pool de 5 conexiones max (`SqlitePoolOptions::new().max_connections(5)`).
- Migraciones automáticas al arrancar (sqlx migrate).
- `DATABASE_URL` por defecto: `sqlite:///app/data/shuul.db?mode=rwc`
- `PRAGMA` features: mode rwc (read-write-create).
- NO hay tablas de requests individuales. Sólo: `rules`, `rule_conditions`, `rate_limit_profiles`, `bans`, `settings`, `stats_cache`.

#### Migraciones

```
backend/migrations/
├── 20260902000000_initial_schema.up.sql                  # Schema completo inicial
├── 20260903000000_add_log_all_requests_setting.up.sql
├── 20260903000001_update_rate_limit_profiles.up.sql
├── 20260903000002_add_scanner_aggressive_profile.up.sql
├── 20260921000000_add_unique_ip_rule_id.up.sql
├── 20260922000000_create_rate_limiter_state.up.sql
├── 20260922000001_update_multipliers.up.sql
├── 20261023000000_normalize_jail_rule_weight.up.sql
├── 20261024000000_add_rule_transformations.up.sql
├── 20261025000000_create_rule_conditions.up.sql
└── 20261026000000_project_is_tor_into_rule_conditions.up.sql  # Backfill `is_tor`/`@truthy` (idempotente)
```

#### Tablas

| Tabla | Propósito |
|---|---|
| `rules` | Reglas WAF + Jail (14 filtros, rate_limit_profile_id FK) |
| `rule_conditions` | Conjunto ordenado de condiciones de cada regla (fuente persistida del matcheo; `position` fija el orden de evaluación, `ON DELETE CASCADE` desde `rules`) |
| `rate_limit_profiles` | Perfiles de rate limiting (max_retry, find_time, fail_codes, escalado) |
| `bans` | Baneos persistentes (IP, rule_id, duración, nivel de escalado) |
| `settings` | Configuración clave-valor (default_rule_mode, log_retention_days, log_all_requests) |
| `stats_cache` | Snapshot JSON de estadísticas (persistido cada 30 min) |
| `ip_lists` | Listas de IPs/CIDR nombradas (reutilizables por `@ipMatchF`) |
| `ip_list_entries` | Entradas (red CIDR) de cada lista (`ON DELETE CASCADE` desde `ip_lists`) |

### IpListStore y `@ipMatchF` (F2c-t)

`IpListStore` (`backend/src/models/ip_list.rs`) mantiene en memoria una instantánea `RwLock<HashMap<String, Arc<Vec<IpNetwork>>>>` (nombre de lista → redes parseadas). Se carga al arranque y se refresca en cada mutación de lista (create/update/delete/rename); cada mutación dispara `reload_rules()` para que las reglas recompilen sus condiciones `@ipMatchF` contra la instantánea nueva.

`@ipMatchF` es la variante de `Operator` que referencia una lista por nombre (`pattern` = nombre). Resolución: en **escritura** (`ConditionInput::compile`) se valida que la lista exista (400 si no); en **lectura** (`operator_from_row`) se resuelve el nombre contra el store — lista ausente produce un conjunto vacío (fail-safe D-E: la condición no casa y emite `debug!`, pero **no se descarta la fila**). El borrado de una lista referenciada está bloqueado por la API (409) y por el trigger `ip_lists_referenced_by_ipmatchf` en la migración. El renombrado actualiza en cascada `rule_conditions.pattern` y recarga reglas, todo en transacción.

### AppState — Estado compartido

```rust
pub struct AppState {
    pub pool: SqlitePool,
    pub secret: String,
    pub geoip: GeoIpService,
    pub rules: Mutex<Vec<CacheRule>>,
    pub stats: StatsCollector,
    pub static_dir: String,
    pub ban_manager: Mutex<BanManager>,
    pub rate_limiter: Mutex<HashMap<i32, RateLimiter>>,
    pub ip_list_store: IpListStore,
    pub settings: Mutex<Settings>,
    pub oidc_metadata: tokio::sync::RwLock<Option<OidcMetadata>>,
    pub jwt_validator: tokio::sync::RwLock<Option<JwtValidator>>,
    pub oidc_states: tokio::sync::Mutex<HashMap<String, (String, Instant)>>,
    pub oidc_client_id: Option<String>,
    pub oidc_redirect_url: Option<String>,
}
```

### Concurrencia

Todos los `MutexGuard` se liberan antes de cualquier `.await`. El orden de adquisición de locks es siempre:

```
rules → rate_limiter → ban_manager
```

Nunca se adquiere un lock en orden inverso para evitar deadlocks. Este patrón se ve explícitamente en `shuul.rs` y `report.rs` — todo el trabajo síncrono (lock, read, match, release) se hace dentro de un bloque `{ }` cuyo ámbito termina antes de cualquier operación async.

### Persistencia de baneos (BanManager)

La unidad de duplicidad de un baneo es la partición `(ip_address, COALESCE(rule_id, 0))`. Por cada partición sobrevive **exactamente una** fila activa —la de `banned_at` más reciente— y las filas de particiones distintas **no se tocan**: dos IPs distintas, o la misma IP con dos `rule_id` (incluido `NULL` frente a uno numérico), conservan su baneo.

`load_from_db()` deduplica en memoria con `ROW_NUMBER()` y a continuación marca `expired = 1` **solo** los duplicados de verdad (`rowid IN (… WHERE rn > 1)`). **Prohibido** cualquier agregado global (`MIN(rowid)` / `MAX(rowid)`) sobre el conjunto de ganadores: colapsa la tabla a **una sola** fila activa y marca el resto como expirado, de modo que **un baneo no sobrevive a un reinicio** (fue el bug real, con evidencia medida en producción). La deduplicación tiene que ser local a cada partición.

El task de fondo de 60 s ejecuta `BanManager::cleanup_expired_db(&pool)` (limpieza **en** DB: marca `expired = 1` las filas temporalmente muertas) además de `cleanup_expired()` (limpieza **en memoria**). La llamada va **fuera** de los ámbitos de `MutexGuard` — ningún guard sobrevive a un `.await`. Marcarlas **no** borra filas (`bans` solo crece): lo que evita es que esas filas zombis se carguen al arrancar y **resuciten el nivel de escalado**. La restauración de `escalation_counts` solo ve, pues, los baneos **vivos** en la carga —siempre que el tick haya corrido antes del apagado: un `kill -9` deja filas muertas con `expired = 0` que sí restauran el nivel hasta el primer tick—, así que el escalado decae con los baneos en lugar de perpetuarse por filas muertas.

La API de bans sirve desde **memoria** (`list_handler` → `active_bans()`), no desde la DB: la tabla es solo el almacén durable y su limpieza no altera lo que muestra la UI.

### Background Tasks

| Tarea | Intervalo | Propósito |
|---|---|---|
| OIDC init | Cada 30s (hasta éxito) | Fetch metadata + JWKS del proveedor OIDC |
| Ban cleanup | Cada 60s | Eliminar bans expirados en memoria (`cleanup_expired`) y en DB (`cleanup_expired_db`), limpiar rate limiters |
| Stats persist | Cada 1800s (30 min) | Guardar snapshot de StatsCollector en SQLite |
| JournaldReader | Streaming continuo (reintento cada 30s) | Leer access logs de Traefik vía la API de Docker (socket o proxy TCP; gatewayd como backend alternativo de menor prioridad) y alimentar el pipeline Jail |

### LogCollector

Colector de logs de auditoría en memoria, implementado como `VecDeque` ring buffer con capacidad configurable en runtime (1000, 5000, 10000, 20000).

- **Global singleton:** `LazyLock<Mutex<LogCollector>>` (`LOG_COLLECTOR`)
- **LogEntry:** timestamp, event type, pipeline, IP, country, rule, path, method, query, user-agent, FQDN, referer, status code, profile, reason
- **Macro compartida:** `audit_log!()` definida con `#[macro_export]` en `log_collector.rs`, importada en `shuul.rs` y `report.rs`
- **Dual output:** el macro escribe a stdout (via `tracing::info!`) Y al ring buffer simultáneamente
- **Sin persistencia:** el buffer se pierde al reiniciar el servidor
- **API:** `GET /api/v1/logs` (listar, filtro `?event=`), `PUT /api/v1/logs/capacity` (cambiar capacidad)
- **Frontend:** `LogsPage` con Table de Ant Design, paginación cliente, filtros por tipo de evento, auto-refresh (3s polling), expandable rows con JSON completo

### StatsCollector

Colector de estadísticas en memoria con:

- `AtomicU64` para totales (allowed/blocked) — sin locks
- `Mutex<HashMap>` para top N (rules, countries, methods, paths, FQDNs)
- 3 series temporales (minute: 60 buckets, hour: 24 buckets, day: 31 buckets)
- Series por método HTTP (method_series)
- `record_blocked()` y `record_allowed()` desde WAF y Jail pipelines
- Snapshot a SQLite cada 30 min (JSON en tabla `stats_cache`)
- Carga del snapshot al arrancar
