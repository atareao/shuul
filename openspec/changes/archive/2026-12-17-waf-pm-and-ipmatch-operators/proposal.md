# Proposal: waf-pm-and-ipmatch-operators

## Why

El motor sabe recorrer un conjunto ordenado de condiciones (F2a), persistirlo en `rule_conditions` (F2b-1), resolver 20 colecciones (F2b-2a y F2b-3) y compararlas con **ocho** operadores: el regex histórico `@rx`, el booleano `@truthy` y los seis operadores de cadena de Coraza (F2c-1). Toda comparación que no sea un regex ni una comparación de cadenas sigue obligando hoy a escribir un regex.

El roadmap (líneas 99-100) nombra las dos carencias concretas que esta entrega cierra:

1. **Listas de palabras.** «User-Agent bots conocidos» se describe hoy como una alternación gigante `(?i)(curl|wget|python-requests|…)`: un regex que crece con la lista, que se recorre entero en cada petición y que es fácil de equivocar. Coraza usa `@pm` (Aho-Corasick), que resuelve **N patrones en una sola pasada** sobre el valor.
2. **Rangos de IP.** Se escriben como regex: `192\.168\.\d+\.\d+` casa con `192.168.999.999`, que no es una dirección IP. Coraza usa `@ipMatch`, que parsea **direcciones y rangos CIDR reales** y por tanto no casa lo que no es una IP.

**F2c-2** cierra las dos con dos operadores nuevos —`@pm` (Aho-Corasick) y `@ipMatch` (CIDR)— **sin que el árbol de dependencias crezca**: `aho-corasick 1.1.4` e `ipnetwork 0.21.1` ya están en `Cargo.lock` como transitivas de `regex` y `maxminddb`; esta entrega solo las declara como dependencias **directas** de `backend/Cargo.toml`. El `ipnetwork` que `PLAN.md` FASE 1 proponía retirar por muerto pasa a tener un uso real.

**Cero cambio observable en modo simple.** El modo simple sigue proyectando **solo** `@rx` y `@truthy`, así que las 42 plantillas y las reglas ya guardadas deciden byte a byte como hoy y la forma del evento de auditoría no cambia. Los dos operadores nuevos solo son alcanzables por la **autoría avanzada**. **No hay migración**: la columna `operator` de `rule_conditions` ya existe, admite texto libre y su `DEFAULT` es `@rx`.

## What Changes

1. **El patrón sigue siendo un dato del operador.** No se toca la IR: `Condition` no gana campos y `project()` no cambia de forma. Cada variante nueva guarda lo que necesita —`@pm` el autómata **y** los patrones que lo construyeron; `@ipMatch` la lista de redes— y `Operator` sigue exponiendo su **patrón canónico** con `pattern() -> Cow<'_, str>`, que es la representación única que la persistencia escribe y la API devuelve.

2. **`@pm` — patrones múltiples con Aho-Corasick.** El valor transformado **casa** si contiene **alguno** de los patrones, con la semántica de Coraza:

   | Aspecto | Contrato |
   |---|---|
   | Separador | **espacios** (ASCII): el patrón es una lista de palabras |
   | Sensibilidad | **insensible a mayúsculas** (ASCII), como Coraza: el operador lo es por definición |
   | Patrón canónico | los elementos, ya normalizados, unidos por **un** espacio |
   | Elementos vacíos | **se descartan** al partir (una racha de espacios es **un** separador) |
   | Patrón sin ningún elemento | **se rechaza** con `400`: un patrón vacío casaría **todo** |
   | Sintaxis Snort (`A|42|C|44|F`) | **fuera de alcance**: el `|` es literal |
   | Pipeline | se aplica al **valor**, nunca al patrón |

3. **`@ipMatch` — direcciones y rangos CIDR.** El valor transformado se **parsea como dirección IP** y **casa** si alguna de las redes del patrón la contiene:

   | Aspecto | Contrato |
   |---|---|
   | Separador | **comas**, con los elementos recortados de espacios |
   | Máscara ausente | se **añade** la máscara completa (`/32` para IPv4, `/128` para IPv6), como Coraza |
   | Patrón canónico | los elementos parseados, en su forma `Display`, unidos por coma **sin espacios** |
   | Elemento irresoluble | **se rechaza** con `400` nombrando el elemento: `192.168.999.999` deja de colar |
   | Valor que no es una IP | **no casa**, con el `debug!` que lo nombra: es lo que el regex actual no hacía |
   | Familias | una red IPv4 no contiene una dirección IPv6, ni al revés |
   | Pipeline | se aplica al **valor**, nunca al patrón |

4. **Dos nombres canónicos de Coraza.** `@pm` y `@ipMatch`, con su grafía exacta. `Operator::name()` pasa a cubrir las **diez** variantes y es la representación que la escritura persiste y la lectura reconoce.

5. **Validación en un solo punto.** `ConditionInput::compile` sigue siendo el **único** punto de validación de la autoría avanzada —lo invocan crear, editar e importar— y pasa a exigir a los dos operadores nuevos un patrón **no vacío** con la forma que cada uno admite: una lista de palabras para `@pm`, una lista de direcciones o rangos CIDR resolubles para `@ipMatch`. Un elemento irresoluble, un patrón que no deje ningún elemento y un operador sobre `is_tor` siguen siendo `400 Bad Request`; la regla no se almacena.

6. **Persistencia y fallo seguro.** `write_conditions` persiste el nombre canónico y el patrón canónico del operador; `operator_from_row` reconstruye el operador desde el nombre y el patrón y **descarta con diagnóstico** —nombrando la fila— una fila irresoluble: operador desconocido, patrón que no deje ningún elemento (`@pm`), elemento que no parsea (`@ipMatch`) o combinación incoherente con la colección. Es el fallo seguro ya establecido para el rollback a una imagen anterior, que no conoce los operadores nuevos.

7. **Evidencia.** Los dos operadores anotan evidencia con el **mismo contrato** que `@rx` y que los operadores de cadena: solo cuando la condición casa **y** su pipeline no está vacía, bajo la clave de la colección —o la clave compuesta `colección[clave]`—. No se inventa forma nueva para el evento de auditoría.

8. **Rendimiento (D9 de F2c-1).** El autómata de Aho-Corasick se construye **una sola vez**, al compilar la regla (validación de la escritura o carga de la caché), nunca por petición: el camino caliente es un recorrido del autómata sobre el valor. `@ipMatch` resuelve su decisión con una búsqueda lineal sobre la lista de redes, que es corta, sin compilar nada.

9. **Frontend.** El catálogo del selector de operador pasa de **siete** a **nueve**: se añaden `@pm` y `@ipMatch`, que como los demás comparadores exigen patrón no vacío. El campo de patrón es el mismo de siempre: la lista de palabras para `@pm` y la lista de direcciones o rangos para `@ipMatch`. La **inferencia de modo simple/avanzado no cambia**.

**Fuera de alcance (sub-entregas siguientes del roadmap):** `@ipMatchF` (lista de IPs en fichero) queda **fuera** de esta entrega o en una sub-entrega propia; `@gt`, `@ge`, `@lt`, `@le`, `@eq` y los validadores `@validateByteRange`, `@validateUrlEncoding`, `@validateUtf8Encoding` (**F2c-3**); `@detectSQLi` y `@detectXSS` (**F5**); la **negación** por condición (`negate`) y la lógica booleana `condition_operator` (**F2d**); y la sintaxis Snort de `@pm` (`A|42|C|44|F`).

## Capabilities

### New Capabilities

- Ninguna.

### Modified Capabilities

- `rules`: el vocabulario de operadores en la columna `operator` de `rule_conditions` y su round-trip, la validación de la autoría avanzada por operador y el catálogo del selector del diálogo de regla.
- `rule-matching`: el contrato de la condición (el operador como sujeto de la decisión, con su patrón) y la evaluación de los dos operadores nuevos.

## Impact

- **Backend:** el vocabulario de operadores (`Operator` gana dos variantes y su patrón canónico); el matcheo (`condition_matches` decide por operador); la validación (`ConditionInput::compile`); la persistencia (`write_conditions` y `operator_from_row`); la representación (`From<&Condition> for ConditionInput`, que ya lee el patrón del operador y no cambia); y las **dependencias directas** (`aho-corasick` e `ipnetwork` en `backend/Cargo.toml`, ambas ya presentes en `Cargo.lock`).
- **Base de datos:** **ninguna migración**. La columna `operator` de `rule_conditions` ya existe, admite texto libre y su `DEFAULT` es `@rx`; los dos nombres nuevos caben en ella sin cambio de esquema. El rollback es revertir la imagen, y las filas con operadores nuevos se descartan con diagnóstico (fallo seguro).
- **API:** superficies **aditivas**: `conditions[].operator` admite dos valores más. El modo simple no cambia.
- **Frontend:** el tipo del operador, el catálogo de operadores y el selector por fila del editor. La validación de fila por operador no cambia: los dos operadores nuevos exigen patrón, como `@rx`.
- **Cambio observable:** **ninguno en modo simple** —`project()` sigue compilando `Operator::Rx` y `@truthy`, así que las 42 plantillas deciden igual y la forma del evento no cambia—. En **modo avanzado** la única diferencia es la que ya establecía F2b-1: el conjunto persistido es exactamente la lista dada.
- **Plantillas:** ninguna se toca. Las 42 siguen describiéndose con los 14 campos y la columna `is_tor`, que se proyectan a `@rx` y `@truthy`.
