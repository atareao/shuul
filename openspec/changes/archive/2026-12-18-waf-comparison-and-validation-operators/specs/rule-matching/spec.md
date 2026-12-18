## MODIFIED Requirements

### Requirement: El matcheo evalúa los operadores de cadena

El conjunto de operadores del matcheo SHALL ser: `@rx` (regex), `@truthy` (booleano, solo para la colección `is_tor`), `@contains`, `@streq`, `@beginsWith`, `@endsWith`, `@within`, `@unconditionalMatch`, `@pm` (patrones múltiples con Aho-Corasick, insensible a mayúsculas) , `@ipMatch` (direcciones y rangos CIDR), los cinco comparadores numéricos (`@gt`, `@ge`, `@lt`, `@le`, `@eq`) y los tres validadores de formato (`@validateByteRange`, `@validateUrlEncoding`, `@validateUtf8Encoding`). Cada condición SHALL declarar **exactamente un** operador, y el operador SHALL llevar consigo el patrón con el que compara: el matcheo NO SHALL recibir el patrón por otro camino.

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

## ADDED Requirements

### Requirement: El matcheo evalúa los comparadores numéricos

El matcheo SHALL evaluar los cinco comparadores numéricos —`@gt` (mayor), `@ge` (mayor o igual), `@lt` (menor), `@le` (menor o igual) y `@eq` (igualdad numérica)— con la semántica de Coraza ajustada al fail-safe de shuul:

- La comparación SHALL hacerse sobre **enteros**, no sobre cadenas ni sobre flotantes: el patrón, ya resuelto en la escritura, es un entero decimal, y el valor transformado SHALL parsearse con esta regla estricta —espacios recortados, signo opcional y **únicamente** dígitos después—;
- `@gt` SHALL casar cuando el valor parseado sea estrictamente mayor que el patrón; `@ge` cuando sea mayor o igual; `@lt` cuando sea menor; `@le` cuando sea menor o igual; y `@eq` cuando sean iguales;
- Un valor que NO parseare como entero estricto NO SHALL casar con ningún comparador y SHALL dejar un `debug!` que nombre la colección y la regla. La coerción silenciosa de Coraza (atoi, que convierte la basura en cero y se detiene en el primer carácter no dígito) queda fuera **deliberadamente**: haría que `@lt 5` casara con cualquier texto no numérico;
- `@eq` SHALL convivir con `@streq`: la primera compara como número —`010` y `10` casan— y la segunda como cadena —`010` y `10` NO casan;
- La decisión SHALL tomarse sobre el valor **ya transformado** por la pipeline de la condición, y la evidencia SHALL seguir el contrato común: solo cuando la condición casa **y** su pipeline no está vacía;
- La colección ausente SHALL seguir regida por el brazo anterior al operador: una condición sobre una colección ausente es neutral y NO impide el match, con o sin comparador;
- Un comparador sobre `is_tor` es incoherente: la escritura lo rechaza y la lectura descarta la fila; si una fila incoherente llegara a evaluarse, NO SHALL casar.

#### Scenario: `@gt` casa con un valor entero mayor que el patrón

- **GIVEN** una condición de operador `@gt` y patrón `100`
- **WHEN** el valor transformado de la colección es `101`
- **THEN** la condición SHALL casar
- **AND** con `100` NO SHALL casar, y con `99` tampoco

#### Scenario: Los límites de `@ge` y `@le` incluyen la igualdad

- **GIVEN** una condición de operador `@ge` y otra de operador `@le`, ambas con patrón `10`
- **WHEN** el valor transformado es `10`
- **THEN** ambas condiciones SHALL casar
- **AND** con `9` solo `@le` SHALL casar, y con `11` solo `@ge`

#### Scenario: `@eq` compara como número y `@streq` como cadena

- **GIVEN** una condición de operador `@eq` y otra de operador `@streq`, ambas con patrón `10`
- **WHEN** el valor transformado es `010`
- **THEN** la condición `@eq` SHALL casar
- **AND** la condición `@streq` NO SHALL casar

#### Scenario: Un valor no numérico no casa con ningún comparador

- **GIVEN** una condición de cualquier comparador —`@gt`, `@ge`, `@lt`, `@le` o `@eq`—
- **WHEN** el valor transformado no es un entero estricto, como `abc`, `10.5` o `12abc`
- **THEN** la condición NO SHALL casar
- **AND** SHALL dejarse un `debug!` que nombre la colección y la regla

#### Scenario: La comparación es entera, no lexicográfica

- **GIVEN** una condición de operador `@gt` con patrón `9`
- **WHEN** el valor transformado es `10`
- **THEN** la condición SHALL casar, porque 10 es mayor que 9
- **AND** una comparación lexicográfica —que ordenaría `10` antes que `9`— NO SHALL aplicarse

#### Scenario: Un comparador sobre `is_tor` es incoherente y no casa

- **GIVEN** una fila incoherente con un operador de comparador sobre la colección `is_tor`
- **WHEN** el matcheo la evalúa
- **THEN** NO SHALL casar

#### Scenario: Un comparador sigue el contrato de evidencia

- **GIVEN** una condición de operador `@lt` con patrón `100`, una pipeline no vacía y un valor que casa
- **WHEN** el matcheo decide
- **THEN** la evidencia SHALL anotar el valor **transformado** bajo la clave de la colección
- **AND** con pipeline vacía NO SHALL anotar evidencia

### Requirement: El matcheo evalúa los validadores de formato

El matcheo SHALL evaluar los tres validadores de formato como **detectores de violación**, con la semántica de Coraza: casan cuando el valor trae el defecto que el validador detecta, y NO casan cuando el valor está limpio:

- `@validateByteRange` SHALL casar si **algún byte** del valor está **fuera** de la lista de bytes y rangos permitidos del patrón —lista canónica: tokens `n` o `min-max` con `0 ≤ min ≤ max ≤ 255`, unidos por coma sin espacios—;
- `@validateUrlEncoding` SHALL casar si el valor contiene una secuencia de escape de URL **mal formada** —un `%` no seguido de exactamente dos dígitos hexadecimales—; un valor sin `%` o con escapes completos SHALL NO casar;
- `@validateUtf8Encoding` SHALL casar si los **bytes** del valor no forman UTF-8 válido —secuencias mal formadas incluidas—; un valor UTF-8 válido, con multibyte incluido, SHALL NO casar;
- Los dos validadores de codificación SHALL recibir el patrón **vacío**; `@validateByteRange` SHALL recibir la lista no vacía;
- La decisión SHALL tomarse sobre el valor **ya transformado** por la pipeline de la condición, y la evidencia SHALL seguir el contrato común;
- La colección ausente SHALL seguir regida por el brazo anterior al operador: neutral, NO impide el match;
- Un validador sobre `is_tor` es incoherente: la escritura lo rechaza y la lectura descarta la fila; si una fila incoherente llegara a evaluarse, NO SHALL casar.

#### Scenario: `@validateByteRange` casa con un byte fuera de los rangos

- **GIVEN** una condición de operador `@validateByteRange` y patrón `32-126`
- **WHEN** el valor transformado contiene un byte de control fuera de `32-126`
- **THEN** la condición SHALL casar, porque detecta el byte inválido
- **AND** un valor formado solo por bytes dentro de `32-126` NO SHALL casar

#### Scenario: `@validateUrlEncoding` casa con un escape mal formado

- **GIVEN** una condición de operador `@validateUrlEncoding` y patrón vacío
- **WHEN** el valor transformado contiene un escape incompleto o con caracteres no hexadecimales
- **THEN** la condición SHALL casar
- **AND** con escapes completos como `%20` o `%C3%A9`, o sin `%` alguno, NO SHALL casar

#### Scenario: `@validateUtf8Encoding` casa con UTF-8 inválido

- **GIVEN** una condición de operador `@validateUtf8Encoding` y patrón vacío
- **WHEN** los bytes del valor transformado no forman UTF-8 válido
- **THEN** la condición SHALL casar
- **AND** un valor UTF-8 válido, con multibyte incluido, NO SHALL casar

#### Scenario: Un validador sobre la colección ausente es neutral

- **GIVEN** una condición de cualquiera de los tres validadores sobre una colección ausente
- **WHEN** el matcheo evalúa la regla
- **THEN** la condición SHALL ser neutral y NO SHALL impedir el match

#### Scenario: Un validador sigue el contrato de evidencia

- **GIVEN** una condición de operador `@validateByteRange` con pipeline no vacía y un valor que casa
- **WHEN** el matcheo decide
- **THEN** la evidencia SHALL anotar el valor **transformado** bajo la clave de la colección
- **AND** con pipeline vacía NO SHALL anotar evidencia
