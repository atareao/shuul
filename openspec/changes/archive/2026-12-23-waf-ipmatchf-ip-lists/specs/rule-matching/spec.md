## MODIFIED Requirements

### Requirement: El matcheo evalúa los operadores de cadena

El conjunto de operadores del matcheo SHALL ser: `@rx` (regex), `@truthy` (booleano, solo para la colección `is_tor`), `@contains`, `@streq`, `@beginsWith`, `@endsWith`, `@within`, `@unconditionalMatch`, `@pm` (patrones múltiples con Aho-Corasick, insensible a mayúsculas), `@ipMatch` (direcciones y rangos CIDR), `@ipMatchF` (redes desde una lista nombrada gestionada por la app), los cinco comparadores numéricos (`@gt`, `@ge`, `@lt`, `@le`, `@eq`) y los tres validadores de formato (`@validateByteRange`, `@validateUrlEncoding`, `@validateUtf8Encoding`). Cada condición SHALL declarar **exactamente un** operador, y el operador SHALL llevar consigo el patrón con el que compara: el matcheo NO SHALL recibir el patrón por otro camino.

La decisión de un operador de cadena SHALL tomarse sobre el valor **ya transformado** por la pipeline de la condición —nunca sobre el patrón, que se usa tal como se compiló—, y SHALL tener esta semántica, idéntica a la de Coraza:

- `@contains` SHALL casar cuando el valor **contenga** el patrón, con distinción de mayúsculas;
- `@streq` SHALL casar cuando el valor sea **exactamente igual** al patrón, con distinción de mayúsculas;
- `@beginsWith` SHALL casar cuando el valor **empiece por** el patrón, con distinción de mayúsculas;
- `@endsWith` SHALL casar cuando el valor **termine por** el patrón, con distinción de mayúsculas;
- `@within` SHALL casar cuando el **valor** (la aguja) sea igual a alguno de los elementos del **patrón** (el pajar), que es una **lista separada por comas**; los elementos SHALL recortarse de espacios antes de comparar y un elemento que quede vacío tras el recorte NO SHALL casar ningún valor: no SHALL comportarse como un comodín. Es el inverso de `@contains`, donde la aguja es el patrón;
- `@unconditionalMatch` SHALL casar **siempre** que la colección esté presente, sea cual sea su valor, y SHALL exigir **patrón vacío**.

La comparación insensible a mayúsculas NO SHALL ser una variante de operador: se obtiene con la transformación `t:lowercase`, que ya se aplica al valor.

Una colección **ausente** NO SHALL casar con ninguno de estos operadores —tampoco con `@unconditionalMatch`— y SHALL emitir el `debug!` que nombra la colección y la regla: el brazo de la colección ausente precede al operador, porque una condición no puede decidir sobre un dato que la petición no trae.

Los operadores de cadena SHALL anotar **evidencia** con el mismo contrato que `@rx`: solo cuando la condición case **y** su pipeline no esté vacía, bajo la clave de la colección —o la clave compuesta `colección[clave]`—, con el valor **transformado**. Con la pipeline vacía NO SHALL anotarse nada, y `@unconditionalMatch` SHALL seguir ese mismo contrato.

Un operador de cadena SHALL ser válido para las colecciones de texto. Sobre la colección booleana `is_tor` SHALL ser **incoherente** y NO SHALL casar, con el diagnóstico que lo nombra: la colección booleana solo se compara con `@truthy`.

La **negación** de una condición (`negate`) NO SHALL aplicarse en esta sub-entrega: toda condición decide en sentido afirmativo.

#### Scenario: `@contains` casa cuando el valor contiene el patrón

- **GIVEN** una regla con una condición de la colección `user_agent`, operador `@contains` y patrón `nikto`
- **WHEN** la petición trae el `User-Agent` `Mozilla/5.0 (Nikto/2.5)`
- **THEN** la condición NO SHALL casar, porque la comparación distingue mayúsculas
- **AND** con el `User-Agent` `nikto/2.5` la condición SHALL casar

#### Scenario: `@streq` casa solo con la igualdad exacta

- **GIVEN** una regla con una condición de la colección `method`, operador `@streq` y patrón `POST`
- **WHEN** la petición trae el método `POST`
- **THEN** la condición SHALL casar
- **AND** con el método `POSTX` o con el método `post` la condición NO SHALL casar

#### Scenario: `@beginsWith` casa por el principio y no por el final

- **GIVEN** una regla con una condición de la colección `path`, operador `@beginsWith` y patrón `/admin`
- **WHEN** la petición trae el path `/admin/users`
- **THEN** la condición SHALL casar
- **AND** con el path `/wp-admin` la condición NO SHALL casar

#### Scenario: `@endsWith` casa por el final y no por el principio

- **GIVEN** una regla con una condición de la colección `request_basename`, operador `@endsWith` y patrón `.exe`
- **WHEN** la petición trae el basename `setup.exe`
- **THEN** la condición SHALL casar
- **AND** con el basename `setup.exe.txt` la condición NO SHALL casar

#### Scenario: `@within` casa cuando el valor es uno de los elementos de la lista

- **GIVEN** una regla con una condición de la colección `method`, operador `@within` y patrón `GET, POST, HEAD`
- **WHEN** la petición trae el método `POST`
- **THEN** la condición SHALL casar, porque el elemento se recorta antes de comparar
- **AND** con el método `PUT` la condición NO SHALL casar

#### Scenario: `@within` es el inverso de `@contains`

- **GIVEN** una condición de la colección `method` con operador `@within` y patrón `GET,POST` y otra con operador `@contains` y el mismo patrón
- **WHEN** la petición trae el método `GET`
- **THEN** la primera SHALL casar, porque el valor es uno de los elementos del patrón
- **AND** la segunda NO SHALL casar, porque el valor no contiene la cadena `GET,POST`

#### Scenario: Un elemento vacío de `@within` no actúa como comodín

- **GIVEN** una regla con una condición de la colección `method`, operador `@within` y patrón `GET,,POST`
- **WHEN** la petición trae el método `PATCH`
- **THEN** la condición NO SHALL casar, porque el elemento vacío del patrón no casa ningún valor

#### Scenario: `@unconditionalMatch` casa siempre que la colección esté presente

- **GIVEN** una regla con una condición de la colección `referer`, operador `@unconditionalMatch` y patrón vacío
- **WHEN** la petición trae cualquier `Referer`
- **THEN** la condición SHALL casar

#### Scenario: La colección ausente no casa ni con `@unconditionalMatch`

- **GIVEN** la misma regla y una petición que no trae el `Referer`
- **THEN** la condición NO SHALL casar
- **AND** la regla NO SHALL casar
- **AND** SHALL emitirse el `debug!` que nombra la colección y la regla

#### Scenario: Un operador de cadena que no casa detiene la conjunción

- **GIVEN** una regla con una condición de `path` con operador `@beginsWith` y patrón `/api` que casa, y otra de `method` con operador `@streq` y patrón `POST` que no casa
- **THEN** la regla NO SHALL casar
- **AND** el cortocircuito SHALL detener el recorrido en la segunda condición

#### Scenario: La pipeline se aplica al valor y nunca al patrón

- **GIVEN** una regla con una condición de la colección `method`, operador `@streq`, patrón `get` y pipeline `lowercase`
- **WHEN** la petición trae el método `GET`
- **THEN** la condición SHALL casar, porque el valor se transforma antes de comparar
- **AND** con el patrón `GET` la condición NO SHALL casar, porque el patrón no se transforma

#### Scenario: La evidencia de un operador de cadena sigue el contrato de `@rx`

- **GIVEN** una regla con una condición de la colección `user_agent`, operador `@contains`, patrón `nikto` y pipeline `lowercase`
- **WHEN** la condición casa
- **THEN** la evidencia SHALL anotar el valor **transformado** bajo la clave `user_agent`

#### Scenario: Un operador de cadena con pipeline vacía no anota evidencia

- **GIVEN** una regla con una condición de la colección `user_agent`, operador `@contains`, patrón `nikto` y pipeline vacía
- **WHEN** la condición casa
- **THEN** NO SHALL anotarse evidencia para esa condición

#### Scenario: Un operador de cadena sobre `is_tor` es incoherente y no casa

- **GIVEN** una condición de la colección `is_tor` con operador `@contains` —combinación que la autoría rechaza y la lectura descarta—
- **WHEN** se evalúa contra una petición marcada como Tor
- **THEN** la condición NO SHALL casar
- **AND** SHALL emitirse el diagnóstico que nombra la colección y el operador

#### Scenario: El modo simple no cambia

- **GIVEN** una regla descrita con los 14 campos y la columna `is_tor`
- **THEN** sus condiciones SHALL llevar los operadores `@rx` y `@truthy`, como antes de esta sub-entrega
- **AND** su resultado de matcheo y su evidencia SHALL ser idénticos a los de F2b-3

### Requirement: El matcheo evalúa los operadores de patrones múltiples y de red

El vocabulario del matcheo SHALL incluir, además de los operadores de cadena, `@pm` (patrones múltiples con el algoritmo de Aho-Corasick), `@ipMatch` (direcciones y rangos CIDR) y `@ipMatchF` (redes desde una lista nombrada gestionada por la app). Cada condición SHALL declarar **exactamente un** operador, y el operador SHALL llevar consigo el patrón con el que compara: el matcheo NO SHALL recibir el patrón por otro camino.

La decisión de los dos operadores SHALL tomarse sobre el valor **ya transformado** por la pipeline de la condición —nunca sobre el patrón, que se usa tal como se compiló— y SHALL tener esta semántica, idéntica a la de Coraza:

- `@pm` SHALL casar cuando el valor **contenga alguno** de los patrones del patrón, que es una **lista de palabras separadas por espacios**. La comparación SHALL ser **insensible a mayúsculas** (ASCII), que es el contrato del operador en Coraza; el patrón NO SHALL transformarse. Un patrón de `@pm` NO SHALL contener espacios: el espacio es el separador.
- `@ipMatch` SHALL casar cuando el valor, **resuelto como dirección IP**, esté contenido en **alguna** de las redes del patrón, que es una **lista separada por comas** de direcciones y rangos en notación CIDR. Un elemento sin máscara SHALL equivaler a la máscara completa (`/32` para IPv4 y `/128` para IPv6), como en Coraza. Una red IPv4 NO SHALL contener una dirección IPv6, ni al revés.
- `@ipMatchF` SHALL casar con la **misma** semántica que `@ipMatch`, salvo que su patrón es el **nombre** de una lista de IPs gestionada por la app: las redes SHALL tomarse de la instantánea de esa lista, no del patrón. Una lista ausente en la instantánea NO SHALL casar y SHALL emitir el `debug!` que la nombra.

El autómata de `@pm` SHALL construirse **una sola vez**, al compilar la condición —la validación de la escritura o la carga de la caché—, y NO SHALL reconstruirse por petición.

Una colección **ausente** NO SHALL casar con ninguno de los dos operadores y SHALL emitir el `debug!` que nombra la colección y la regla: el brazo de la colección ausente precede al operador, porque una condición no puede decidir sobre un dato que la petición no trae.

Cuando el valor de `@ipMatch` **no** sea una dirección IP resoluble, la condición NO SHALL casar y SHALL emitirse el `debug!` que nombra la colección y el valor descartado: es la diferencia con el regex al que el operador sustituye, que casaba valores como `192.168.999.999`.

Los dos operadores SHALL anotar **evidencia** con el mismo contrato que `@rx` y que los operadores de cadena: solo cuando la condición case **y** su pipeline no esté vacía, bajo la clave de la colección —o la clave compuesta `colección[clave]`—, con el valor **transformado**.

Los dos operadores SHALL ser válidos para las colecciones de texto. Sobre la colección booleana `is_tor` SHALL ser **incoherentes** y NO SHALL casar, con el diagnóstico que los nombra: la colección booleana solo se compara con `@truthy`.

La **negación** de una condición (`negate`) NO SHALL aplicarse en esta sub-entrega: toda condición decide en sentido afirmativo.

#### Scenario: `@pm` casa cuando el valor contiene alguna de las palabras

- **GIVEN** una regla con una condición de la colección `user_agent`, operador `@pm` y patrón `curl wget nikto`
- **WHEN** la petición trae el `User-Agent` `Wget/1.21.3`
- **THEN** la condición SHALL casar

#### Scenario: `@pm` no casa cuando el valor no contiene ninguna de las palabras

- **GIVEN** la misma regla
- **WHEN** la petición trae el `User-Agent` `Mozilla/5.0`
- **THEN** la condición NO SHALL casar

#### Scenario: `@pm` es insensible a mayúsculas

- **GIVEN** una regla con una condición de la colección `user_agent`, operador `@pm` y patrón `Nikto`
- **WHEN** la petición trae el `User-Agent` `NIKTO/2.5`
- **THEN** la condición SHALL casar, porque el operador no distingue mayúsculas

#### Scenario: `@pm` casa por cualquiera de sus patrones

- **GIVEN** una regla con una condición de la colección `user_agent`, operador `@pm` y patrón `curl wget python-requests`
- **WHEN** la petición trae el `User-Agent` `python-requests/2.31.0`
- **THEN** la condición SHALL casar

#### Scenario: `@ipMatch` casa una dirección dentro de un rango

- **GIVEN** una regla con una condición de la colección `ip_address`, operador `@ipMatch` y patrón `10.0.0.0/8`
- **WHEN** la petición trae la dirección `10.10.50.7`
- **THEN** la condición SHALL casar

#### Scenario: `@ipMatch` casa una dirección exacta sin máscara

- **GIVEN** una regla con una condición de la colección `ip_address`, operador `@ipMatch` y patrón `192.168.1.100`
- **WHEN** la petición trae la dirección `192.168.1.100`
- **THEN** la condición SHALL casar, porque la máscara ausente equivale a `/32`
- **AND** con la dirección `192.168.1.101` la condición NO SHALL casar

#### Scenario: `@ipMatch` casa si la dirección está en alguna de las redes

- **GIVEN** una regla con una condición de la colección `ip_address`, operador `@ipMatch` y patrón `10.0.0.0/8,172.16.0.0/12`
- **WHEN** la petición trae la dirección `172.20.1.1`
- **THEN** la condición SHALL casar

#### Scenario: `@ipMatch` no casa una dirección fuera de todos los rangos

- **GIVEN** la misma regla
- **WHEN** la petición trae la dirección `203.0.113.7`
- **THEN** la condición NO SHALL casar

#### Scenario: `@ipMatch` no casa un valor que no es una dirección

- **GIVEN** una regla con una condición de la colección `ip_address`, operador `@ipMatch` y patrón `192.168.0.0/16`
- **WHEN** la petición trae el valor `192.168.999.999`
- **THEN** la condición NO SHALL casar, porque el valor no es una dirección IP resoluble
- **AND** SHALL emitirse el `debug!` que nombra la colección y el valor descartado

#### Scenario: `@ipMatch` no casa entre familias distintas

- **GIVEN** una regla con una condición de la colección `ip_address`, operador `@ipMatch` y patrón `10.0.0.0/8`
- **WHEN** la petición trae la dirección `2001:db8::1`
- **THEN** la condición NO SHALL casar

#### Scenario: La colección ausente no casa ni con `@pm` ni con `@ipMatch`

- **GIVEN** una regla con una condición de la colección `referer` y operador `@pm`, y una petición que no trae el `Referer`
- **THEN** la condición NO SHALL casar
- **AND** la regla NO SHALL casar
- **AND** SHALL emitirse el `debug!` que nombra la colección y la regla

#### Scenario: La pipeline se aplica al valor y nunca al patrón

- **GIVEN** una regla con una condición de la colección `user_agent`, operador `@pm`, patrón `Nikto` y pipeline `lowercase`
- **WHEN** la petición trae el `User-Agent` `NIKTO/2.5`
- **THEN** la condición SHALL casar
- **AND** el patrón NO SHALL transformarse

#### Scenario: La evidencia de `@pm` y de `@ipMatch` sigue el contrato de `@rx`

- **GIVEN** una regla con una condición de la colección `user_agent`, operador `@pm`, patrón `nikto` y pipeline `lowercase`
- **WHEN** la condición casa
- **THEN** la evidencia SHALL anotar el valor **transformado** bajo la clave `user_agent`

#### Scenario: Un operador de patrones múltiples o de red con pipeline vacía no anota evidencia

- **GIVEN** una regla con una condición de la colección `user_agent`, operador `@pm`, patrón `nikto` y pipeline vacía
- **WHEN** la condición casa
- **THEN** NO SHALL anotarse evidencia para esa condición

#### Scenario: `@pm` o `@ipMatch` sobre `is_tor` es incoherente y no casa

- **GIVEN** una condición de la colección `is_tor` con operador `@ipMatch` —combinación que la autoría rechaza y la lectura descarta—
- **WHEN** se evalúa contra una petición marcada como Tor
- **THEN** la condición NO SHALL casar
- **AND** SHALL emitirse el diagnóstico que nombra la colección y el operador

#### Scenario: El modo simple no produce ninguno de los dos operadores

- **GIVEN** una regla descrita con los 14 campos y la columna `is_tor`
- **THEN** sus condiciones SHALL llevar los operadores `@rx` y `@truthy`, como antes de esta sub-entrega
- **AND** NO SHALL generarse ninguna condición con `@pm` ni con `@ipMatch`
- **AND** su resultado de matcheo y su evidencia SHALL ser idénticos a los de F2c-1

#### Scenario: `@ipMatchF` casa una dirección de la lista nombrada

- **GIVEN** una regla con una condición de la colección `ip_address`, operador `@ipMatchF` y patrón `blocklist`, y una lista `blocklist` con `10.0.0.0/8`
- **WHEN** la petición trae la dirección `10.10.50.7`
- **THEN** la condición SHALL casar

#### Scenario: `@ipMatchF` no casa una dirección ajena ni un valor no-IP

- **GIVEN** la misma regla
- **WHEN** la petición trae la dirección `203.0.113.7`, o el valor `192.168.999.999`
- **THEN** la condición NO SHALL casar
- **AND** con el valor no-IP SHALL emitirse el `debug!` que nombra la colección y el valor descartado

#### Scenario: `@ipMatchF` con una lista ausente no casa y deja diagnóstico

- **GIVEN** una regla con `@ipMatchF` sobre una lista `blocklist` que ya no está en la instantánea
- **WHEN** la condición se evalúa
- **THEN** la condición NO SHALL casar
- **AND** SHALL emitirse el `debug!` que nombra la lista ausente

#### Scenario: `@ipMatchF` sobre `is_tor` es incoherente

- **GIVEN** una condición de la colección `is_tor` con operador `@ipMatchF` —combinación que la autoría rechaza (400) y la lectura descarta—
- **THEN** la condición NO SHALL casar
- **AND** SHALL emitirse el diagnóstico que nombra la colección y el operador
