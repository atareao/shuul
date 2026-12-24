# request-extraction Specification

## Purpose
Define cómo se construye la vista de la petición que el WAF y el Jail evalúan a partir de las cabeceras de reenvío: qué campos se extraen, de dónde sale cada uno, y —de forma señalada— cómo se resuelve la dirección del cliente a una sola dirección y de quién se fía esa cabecera.

## Requirements

### Requirement: La dirección del cliente se resuelve a una sola dirección

`NewRequest::ip_address` SHALL contener **exactamente una** dirección IP, o `None`. NO SHALL contener nunca una lista, una coma ni espacios.

`X-Forwarded-For` SHALL interpretarse como una **cadena** de saltos, no como un valor opaco. Cuando traiga varios elementos separados por comas, la dirección SHALL ser **el último elemento**, por ser el que observó el salto más próximo: el mismo del que el pipeline Jail deriva la dirección al leer el access log. Los elementos que un cliente pueda anteponer NO SHALL decidir la dirección.

Los espacios alrededor del elemento elegido SHALL ignorarse.

Cuando la cabecera falte, esté vacía, o el elemento elegido NO sea una `IpAddr` válida, `ip_address` SHALL ser `None` y SHALL emitirse un diagnóstico que nombre el valor descartado. Una cabecera ausente o vacía NO SHALL producir diagnóstico.

#### Scenario: Un solo valor
- **WHEN** la petición trae `X-Forwarded-For: 203.0.113.7`
- **THEN** `ip_address` SHALL ser `Some("203.0.113.7")`

#### Scenario: Una cadena de saltos
- **WHEN** la petición trae `X-Forwarded-For: 192.0.2.1, 203.0.113.7`
- **THEN** `ip_address` SHALL ser `Some("203.0.113.7")`
- **AND** NO SHALL ser `"192.0.2.1, 203.0.113.7"`

#### Scenario: Una cadena con espacios alrededor de los elementos
- **WHEN** la petición trae `X-Forwarded-For: 192.0.2.1 ,  203.0.113.7`
- **THEN** `ip_address` SHALL ser `Some("203.0.113.7")`

#### Scenario: Una dirección IPv6
- **WHEN** la petición trae `X-Forwarded-For: 2001:db8::1`
- **THEN** `ip_address` SHALL ser `Some("2001:db8::1")`

#### Scenario: Un valor que no es una dirección
- **WHEN** la petición trae `X-Forwarded-For: no-soy-una-direccion`
- **THEN** `ip_address` SHALL ser `None`
- **AND** SHALL emitirse un diagnóstico que nombre el valor descartado

#### Scenario: Una cadena cuya cola no es una dirección
- **WHEN** la petición trae `X-Forwarded-For: 192.0.2.1, no-soy-una-direccion`
- **THEN** `ip_address` SHALL ser `None`
- **AND** SHALL emitirse un diagnóstico que nombre el valor descartado

#### Scenario: Cabecera ausente
- **WHEN** la petición no trae `X-Forwarded-For`
- **THEN** `ip_address` SHALL ser `None`
- **AND** NO SHALL emitirse diagnóstico

#### Scenario: Cabecera vacía
- **WHEN** la petición trae `X-Forwarded-For` con el valor vacío
- **THEN** `ip_address` SHALL ser `None`
- **AND** NO SHALL emitirse diagnóstico

#### Scenario: La dirección coincide con la que usa el pipeline Jail
- **WHEN** el pipeline Jail registra un baneo para la dirección que deriva del access log de una petición
- **AND** esa misma petición llega después al pipeline WAF
- **THEN** la comprobación de baneos SHALL evaluarse contra esa misma dirección
- **AND** NO SHALL quedar sin evaluar por un valor que no se pueda parsear

### Requirement: La cabecera no se cree por defecto: se cree si el despliegue lo declara

La fiabilidad de `X-Forwarded-For` NO SHALL depender de que el cliente se abstenga de enviarla, sino de que el despliegue la elimine. Shuul NO SHALL asumir que la cabecera que recibe procede de un salto de confianza.

La guía de despliegue SHALL nombrar la opción de Traefik que gobierna esa confianza con su nombre correcto —`trustForwardHeader`— y NO SHALL nombrar una opción inexistente.

La guía SHALL declarar el orden: primero la resolución de la dirección a un solo valor, después la confianza en la cabecera del despliegue.

#### Scenario: La guía nombra la opción correcta
- **WHEN** se inspecciona la guía de despliegue
- **THEN** SHALL nombrar `trustForwardHeader`
- **AND** NO SHALL nombrar `trustForwarders` ni ninguna otra opción que Traefik no reconozca

#### Scenario: La guía declara de quién se fía
- **WHEN** se inspecciona la guía de despliegue
- **THEN** SHALL declarar que la dirección que Shuul comprueba solo es fiable cuando el despliegue elimina las cabeceras `X-Forwarded-*` que envía el cliente

#### Scenario: La guía declara el orden
- **WHEN** se inspecciona la guía de despliegue
- **THEN** SHALL declarar que la resolución de la dirección a un solo valor va antes que la confianza en la cabecera

### Requirement: Todo consumidor de la dirección del cliente usa la dirección resuelta

`NewRequest::from_request()` SHALL resolver la dirección del cliente **una sola vez** y SHALL usar ese mismo valor en **todos** los consumidores que dependan de ella: el campo `ip_address`, la consulta al servicio GeoIP y la consulta al filtro de Tor. NO SHALL entregar la cabecera `X-Forwarded-For` sin resolver a ninguno de ellos.

El valor que SHALL llegar a esos consumidores es el de `ip_address`: **exactamente una** dirección, ya recortada y validada como `IpAddr`, según el requisito «La dirección del cliente se resuelve a una sola dirección».

Cuando `ip_address` sea `None` —cabecera ausente, vacía o irresoluble— la consulta GeoIP y la consulta de Tor NO SHALL ejecutarse, y `city_name`, `country_name`, `country_code` e `is_tor` SHALL ser `None`. NO SHALL emitirse un diagnóstico de sintaxis de dirección procedente de los consumidores.

#### Scenario: Una cadena de saltos con GeoIP disponible
- **WHEN** la petición trae `X-Forwarded-For: 192.0.2.1, 203.0.113.7` y hay un servicio GeoIP disponible
- **THEN** la consulta GeoIP SHALL hacerse contra `203.0.113.7`
- **AND** NO SHALL hacerse contra `"192.0.2.1, 203.0.113.7"`

#### Scenario: Una cadena de saltos con el filtro de Tor disponible
- **WHEN** la petición trae `X-Forwarded-For: 192.0.2.1, 203.0.113.7` y hay un servicio Tor con su lista cargada
- **THEN** la consulta de Tor SHALL hacerse contra `203.0.113.7`
- **AND** `is_tor` SHALL ser `Some(_)`
- **AND** NO SHALL ser `None` por culpa de la cadena

#### Scenario: Una dirección irresoluble no se consulta
- **WHEN** la petición trae `X-Forwarded-For: no-soy-una-direccion`
- **THEN** la consulta GeoIP NO SHALL ejecutarse
- **AND** la consulta de Tor NO SHALL ejecutarse
- **AND** `country_code`, `country_name`, `city_name` e `is_tor` SHALL ser `None`

#### Scenario: Un solo valor sigue resolviéndose igual
- **WHEN** la petición trae `X-Forwarded-For: 8.8.8.8`
- **THEN** la consulta GeoIP y la consulta de Tor SHALL hacerse contra `8.8.8.8`

### Requirement: La extracción resuelve las colecciones nuevas del WAF

La extracción de la petición del pipeline del WAF SHALL resolver, además de los campos actuales, las colecciones siguientes a partir del encabezado HTTP recibido:

- **cookies:** los pares `nombre=valor` del encabezado `Cookie`, con el nombre como clave.
- **cabeceras:** todas las cabeceras de la petición, con el nombre en minúsculas como clave y su valor.
- **argumentos del query:** los pares `nombre=valor` del *query string*, con el nombre como clave y el valor **crudo** (sin decodificar), igual que el campo `query`.
- **basename:** el último segmento no vacío del path.
- **extensión:** la subcadena tras el último punto del basename, cuando ese punto no es el primer carácter.

Los valores de los argumentos del query SHALL llegar **crudos** (codificados), igual que el campo `query`, para que la pipeline de transformaciones los decodifique.

Una entrada ausente o con valor vacío SHALL representarse como ausencia: no SHALL aparecer en la colección.

#### Scenario: Las cookies se extraen del encabezado Cookie

- **GIVEN** una petición con `Cookie: a=1; b=2`
- **THEN** la colección de cookies SHALL contener `a→1` y `b→2`

#### Scenario: Las cabeceras se extraen con el nombre en minúsculas

- **GIVEN** una petición con `Authorization: Bearer x`
- **THEN** la colección de cabeceras SHALL contener `authorization→Bearer x`

#### Scenario: Los argumentos del query se extraen uno a uno y crudos

- **GIVEN** una petición con `?id=1%20union&x=2`
- **THEN** la colección de argumentos SHALL contener `id→1%20union` y `x→2`
- **AND** el valor de `id` SHALL conservar el `%20` sin decodificar

#### Scenario: El basename y la extensión se derivan del path

- **GIVEN** una petición con path `/a/b/index.php`
- **THEN** el basename SHALL ser `index.php`
- **AND** la extensión SHALL ser `php`

#### Scenario: No hay basename ni extensión sin último segmento

- **GIVEN** una petición cuyo path es `/`
- **THEN** el basename y la extensión SHALL estar ausentes

#### Scenario: La extracción del Jail conserva lo derivable de su payload

- **GIVEN** una petición del pipeline Jail cuyo payload trae `path` y `query`
- **THEN** los argumentos del query, el basename y la extensión SHALL derivarse de él
- **AND** las cookies y las cabeceras SHALL quedar ausentes, porque su payload no las trae

### Requirement: El cuerpo de la petición se captura de forma acotada

Cuando una petición incluye cuerpo, `NewRequest` SHALL exponerlo como `body: Option<String>` y sus argumentos parseados como `post_args: BTreeMap<String, String>`.

La captura SHALL respetar el límite `max_body_bytes` (configuración, default 1_000_000 bytes). Un cuerpo que exceda el límite SHALL ser truncado/descartado para el matcheo (no se carga completo en memoria más allá del límite) y NO SHALL provocar un error 500 en el pipeline.

Cuando el cuerpo no está disponible (p. ej. flujo ForwardAuth sin body, o petición sin body), `body` SHALL ser `None` y `post_args` SHALL estar vacío. La ausencia de body NO SHALL producir diagnóstico de error.

#### Scenario: Cuerpo form-urlencoded presente
- **GIVEN** una petición POST con `Content-Type: application/x-www-form-urlencoded` y cuerpo `user=admin&pass=' OR 1=1--`
- **WHEN** se construye el `NewRequest`
- **THEN** `body` SHALL contener el cuerpo raw (sujeto al límite)
- **AND** `post_args` SHALL contener `{"user": "admin", "pass": "' OR 1=1--"}` (valores crudos)

#### Scenario: Cuerpo JSON presente
- **GIVEN** una petición POST con `Content-Type: application/json` y cuerpo `{"q":"<script>alert(1)</script>"}`
- **WHEN** se construye el `NewRequest`
- **THEN** `body` SHALL contener el cuerpo raw
- **AND** `post_args` SHALL exponer pares clave/valor de primer nivel extraíbles como cadenas (best-effort)

#### Scenario: Cuerpo ausente (ForwardAuth sin body)
- **GIVEN** una petición que llega por ForwardAuth sin cuerpo
- **WHEN** se construye el `NewRequest`
- **THEN** `body` SHALL ser `None`
- **AND** `post_args` SHALL estar vacío
- **AND** NO SHALL emitirse error

#### Scenario: Cuerpo excede el límite
- **GIVEN** `max_body_bytes = 1024` y una petición con cuerpo de 2048 bytes
- **WHEN** se construye el `NewRequest`
- **THEN** el matcheo SHALL usar como máximo 1024 bytes del cuerpo
- **AND** el pipeline SHALL continuar (sin 500)

### Requirement: El payload de report puede transportar cuerpo

`ReportPayload` SHALL aceptar un campo opcional `body` (string). Cuando esté presente y no vacío, el pipeline Jail SHALL construir el `NewRequest` incluyendo ese cuerpo y derivando `post_args`.

#### Scenario: Report con body
- **GIVEN** un `POST /api/v1/report` con `body` conteniendo un payload sospechoso
- **WHEN** el pipeline Jail evalúa reglas
- **THEN** las reglas con colección `request_body`/`args_post` SHALL poder matchear sobre ese cuerpo

#### Scenario: Report sin body (compatibilidad)
- **GIVEN** un `POST /api/v1/report` sin campo `body`
- **WHEN** se deserializa el payload
- **THEN** SHALL deserializarse correctamente (backward compatible)
- **AND** `body` SHALL ser `None`
