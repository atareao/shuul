# Design: waf-pm-and-ipmatch-operators

## Contexto

Ver `proposal.md — Why`. F2a dejó el matcheo sobre un conjunto ordenado de condiciones; F2b-1 hizo de `rule_conditions` la fuente persistida; F2b-2a amplió el vocabulario con las colecciones con clave; F2b-3 añadió la colección booleana `is_tor` y su operador `@truthy`; F2c-1 abrió el vocabulario con los seis operadores de cadena y el selector de operador por fila. `Operator` tiene hoy **ocho** variantes y el patrón es un **dato del operador**, servido por `Operator::pattern()`.

Tres restricciones del sistema condicionan el diseño:

1. **El modo simple no puede cambiar.** Las 42 plantillas y las reglas guardadas con los 14 campos y la columna `is_tor` deben decidir byte a byte igual que hoy, y la forma del evento de auditoría también.
2. **La columna `operator` es texto libre y ya existe.** Nació en F2b-1 con `DEFAULT '@rx'` y F2b-3 la abrió a `@truthy`; F2c-1 la abrió a los seis de cadena. Añadir dos nombres más no cambia el esquema.
3. **El patrón canónico tiene que ser reconstruible.** `Operator::pattern()` es la representación única que la persistencia escribe y la API devuelve, así que cada variante nueva tiene que poder decir su patrón sin depender del estado del proceso. El autómata de Aho-Corasick **no expone** los patrones con los que se construyó: hay que guardarlos junto a él.

## Objetivos y no-objetivos

**Objetivos:**

- `@pm` con Aho-Corasick, lista separada por espacios, insensible a mayúsculas (ASCII), con el autómata construido una sola vez.
- `@ipMatch` con direcciones y rangos CIDR reales, lista separada por comas, máscara completa implícita.
- Validación por operador en el único punto de validación de la autoría avanzada, con `192.168.999.999` rechazado.
- Round-trip estable por `rule_conditions` y descarte de la fila irresoluble con diagnóstico.
- Las dos dependencias declaradas como **directas**, sin que el árbol crezca.
- Catálogo del selector ampliado a nueve, con la inferencia de modo intacta.

**No-objetivos:**

- `@ipMatchF` (lista de IPs en fichero) → fuera de esta entrega, o en una sub-entrega propia.
- `@gt`, `@ge`, `@lt`, `@le`, `@eq` y `@validateByteRange`, `@validateUrlEncoding`, `@validateUtf8Encoding` → **F2c-3**.
- `@detectSQLi` y `@detectXSS` → **F5**.
- `negate` por condición y `condition_operator` (`and`/`or`) → **F2d**.
- La **sintaxis Snort** de `@pm` (`A|42|C|44|F`): Coraza la documenta y no la implementa (su código lleva el `TODO`); aquí el `|` es un carácter literal.
- El atajo de longitud mínima de Coraza (`minLen`): es una optimización sin efecto en la decisión, y la ganancia de `@pm` es el autómata, no el atajo.

## Decisiones

### D1. El patrón sigue viviendo en el operador

`Operator` gana dos variantes y ninguna toca la IR:

- `Pm { patterns: Vec<String>, matcher: AhoCorasick }` — los patrones **y** el autómata que los implementa. Los patrones se guardan porque el autómata no los expone y `pattern()` tiene que poder reconstruir el patrón canónico; el autómata se guarda porque es lo que decide y **construirlo es caro**: se hace una sola vez, al compilar la regla.
- `IpMatch(Vec<IpNetwork>)` — la lista de redes ya parseadas, en el mismo estilo que `Within(Vec<String>)`.

`pattern()` se amplía con dos brazos: `Pm` → los patrones unidos por **un** espacio; `IpMatch` → las redes en su forma `Display`, unidas por coma **sin espacios**. Sigue siendo la representación única: `From<&Condition>`, `write_conditions` y la evidencia **no** ramifican por variante.

La invariante de `Pm` —«el autómata reconoce exactamente `patterns`»— la sostienen sus **dos únicos constructores en producción**: `resolve_operator` (la escritura) y `operator_from_row` (la lectura), que construyen el autómata y los patrones a la vez. No hay un tercer camino que pueda desalinearlos.

### D2. Nombres canónicos de Coraza

`@pm` y `@ipMatch`, con la grafía exacta de Coraza. `Operator::name()` pasa a cubrir las diez variantes y sigue siendo la representación única: la que la escritura persiste y la que la lectura reconoce.

### D3. La validación por operador vive en el compilador de condiciones

`ConditionInput::compile` sigue siendo el **único** punto de validación de la autoría avanzada —lo invocan crear, editar e importar— y pasa a resolver los dos operadores nuevos con esta tabla, sin excepciones:

| Operador | Colección | Patrón |
|---|---|---|
| `@pm` | cualquiera de texto | lista de palabras separadas por **espacios**; al menos **un** elemento no vacío |
| `@ipMatch` | cualquiera de texto | lista separada por **comas**; cada elemento **no vacío** y resoluble como dirección o rango CIDR |
| `@pm` o `@ipMatch` | `is_tor` | `400` |

`@pm` parte el patrón por **espacios en blanco** y **descarta los elementos vacíos**; si no queda ninguno —patrón vacío o de solo espacios—, es `400`. `@ipMatch` parte por **comas**, **recorta** cada elemento, y lo parsea con `IpNetwork::from_str`; un elemento vacío o que no parsee es `400`, con el elemento nombrado en el motivo. Es lo que hace que `192.168.999.999` —que el regex `192\.168\.\d+\.\d+` aceptaba— se rechace al guardar la regla.

Un operador desconocido sigue siendo `400 Bad Request` nombrando el motivo, y la regla no se almacena. Las transformaciones siguen resolviéndose con `TransformationPipeline::parse` para todos los operadores.

### D4. Los dos operadores admiten pipeline, con el contrato vigente

La pipeline de la condición se aplica al **valor de la petición** —nunca al patrón, que se usa tal como se compiló— y el operador decide sobre el resultado. Es el contrato que ya rige para `@rx` y para los operadores de cadena.

En `@ipMatch` el valor **transformado** es el que se parsea como `IpAddr`: si no parsea, la condición no casa y se emite el `debug!` que nombra la colección y el valor descartado. Es el cambio de comportamiento que justifica el operador: el regex casaba `192.168.999.999`; `@ipMatch` no.

### D5. Persistencia y fallo seguro

`write_conditions` persiste `condition.operator.name()` en la columna `operator` y `condition.operator.pattern()` en la columna `pattern`. `operator_from_row` reconstruye el operador desde el nombre y el patrón, y **descarta** la fila con un diagnóstico que la nombra cuando:

- el nombre del operador es **desconocido** —el caso del rollback a una imagen anterior, que no conoce los dos nombres nuevos—;
- el patrón de `@pm` **no deja ningún elemento** (vacío o de solo espacios);
- un elemento de `@ipMatch` está **vacío** o **no parsea** como dirección o rango CIDR;
- la combinación colección/operador es incoherente (`@pm` o `@ipMatch` sobre `is_tor`, `is_tor` con un operador distinto de `@truthy`).

Descartar en vez de aplicar mal es el **fallo seguro** ya establecido. La comprobación se concentra en el punto único de reconstrucción (`operator_from_row`) para que `read_conditions` y `read_conditions_batch` no puedan divergir.

### D6. Evidencia: el mismo contrato que `@rx`

Los dos operadores anotan evidencia **solo** cuando la condición casa **y** su pipeline no está vacía, bajo la clave de la colección —o la clave compuesta `colección[clave]` para las colecciones con clave—, con el valor **transformado**. No se inventa forma nueva para el evento de auditoría.

### D7. Cero cambio observable y sin migración

`project()` sigue compilando **siempre** `Operator::Rx` —y `Operator::Truthy` para la columna `is_tor`—, así que el modo simple produce exactamente el mismo conjunto que hoy y las 42 plantillas deciden igual. Los dos operadores nuevos solo son alcanzables por **autoría avanzada**.

**No hay migración**: la columna `operator` de `rule_conditions` ya existe, es `TEXT NOT NULL DEFAULT '@rx'` y admite cualquier texto. Las reglas ya almacenadas conservan `@rx`/`@truthy` y se leen igual.

### D8. El selector amplía su catálogo a nueve

`ConditionOperator` pasa a la unión de los diez nombres y `EditableConditionOperator` a los nueve editables; `CONDITION_OPERATORS` gana `@pm` y `@ipMatch`. No hay ninguna lógica nueva de editor: los dos comparan contra el patrón, así que `operatorRequiresPattern` **no cambia** —solo `@unconditionalMatch` devuelve falso— y el campo de patrón es el de siempre. `is_tor` sigue conservando el operador fijo `@truthy` y sin selector.

**La inferencia de modo no cambia.** Sigue comparando las condiciones recibidas con la proyección de los 14 campos y de la columna `is_tor`, que solo produce `@rx` y `@truthy`: una regla avanzada con `@pm` o `@ipMatch` **difiere** de esa proyección y por tanto abre en avanzado con su lista sembrada, sin pérdida.

### D9. Rendimiento

El autómata de Aho-Corasick se construye **una vez**, al compilar la regla —la validación de la escritura o la carga de la caché—, igual que hoy se compila el `Regex` de `@rx`. El camino caliente es un único recorrido del autómata sobre el valor transformado, sin compilar ni analizar nada por petición; es exactamente la razón por la que el roadmap justifica `@pm` frente a la alternación de regex.

`@ipMatch` resuelve su decisión con una búsqueda lineal sobre la lista de redes —un puñado de rangos, no un catálogo— y una comparación de bits por red; no procede ni un índice ni un árbol.

### D10. Dos dependencias directas, sin que el árbol crezca

`backend/Cargo.toml` declara `aho-corasick` e `ipnetwork` como dependencias **directas**. Las dos ya están en `Cargo.lock` —`aho-corasick 1.1.4` como transitiva de `regex` y `ipnetwork 0.21.1` como transitiva de `maxminddb`—, así que **el árbol no crece**: no se descarga ninguna caja nueva, no aparece ninguna licencia nueva y el binario no gana código que ya no estuviera enlazado. Lo que cambia es la declaración, no el conjunto.

## Divergencias deliberadas con Coraza

Quedan escritas en las specs, con su escenario, porque son decisiones y no accidentes:

1. **`@pm` y los elementos vacíos.** Coraza parte el argumento con `strings.Split(data, " ")` y **no** filtra: una racha de espacios produce un patrón vacío, y un patrón vacío casa **cualquier** entrada —el propio código de Coraza lo reconoce al desactivar su atajo de longitud mínima—. Shuul **descarta** los elementos vacíos al partir (una racha de espacios es **un** separador) y **rechaza** con `400` el patrón que no deje ninguno. Un `@pm` no puede casar todo por un espacio de más.
2. **`@pm` y el alcance de la insensibilidad.** Coraza normaliza el patrón con `strings.ToLower` (Unicode) y construye el autómata con `AsciiCaseInsensitive`. Shuul construye el autómata con `ascii_case_insensitive` y **conserva** los patrones tal como se escribieron, para que el patrón canónico sea fiel y el round-trip estable. La insensibilidad es, por tanto, **ASCII**, igual que la del autómata de Coraza.
3. **`@pm` y la sintaxis Snort.** `A|42|C|44|F` **no** se interpreta: el `|` es literal.
4. **`@ipMatch` y la colección ausente.** El brazo de la colección ausente **precede** al operador —es el fail-open deliberado, hermano del de `@unconditionalMatch`—, así que `@ipMatch` **no** casa cuando la petición no trae la colección, con su `debug!`.
5. **`@ipMatch` y el valor que no es una IP.** No casa, con el `debug!` que lo nombra. Es la mejora de seguridad que el roadmap reclama frente al regex.
6. **`@ipMatch` y las direcciones IPv4-mapped IPv6.** Go normaliza una dirección 4-en-6 —`::ffff:10.1.2.3`— con `To4()` antes de compararla, así que casa una red IPv4 como `10.0.0.0/8`. `ipnetwork` compara por **familia**: una red IPv4 solo contiene direcciones IPv4, así que esa dirección **no** casa. El comportamiento de Shuul es el estricto, coherente con «una red IPv4 NO SHALL contener una dirección IPv6, ni al revés».

## Riesgos y compromisos

- **El caso peligroso: una regla simple que cambiara de comportamiento.** El riesgo no es un operador nuevo, sino que la generalización toque el camino del modo simple. → `project()` sigue compilando `Operator::Rx`/`Truthy` y los tests de equivalencia sobre las 42 plantillas se mantienen verdes; el escenario «el modo simple no cambia» queda escrito en la spec de `rules`.
- **`@pm` con un patrón vacío o de solo espacios.** Un autómata construido con un patrón vacío casa **todo**: sería un `@unconditionalMatch` encubierto y fail-open. → Se descartan los elementos vacíos y se exige que quede al menos uno, en la escritura (400) y en la lectura (descarte con diagnóstico).
- **`@ipMatch` con un elemento que no parsea.** Un elemento inválido podría interpretarse como «todo el rango» o ignorarse en silencio. → Se rechaza en la escritura (400) y se descarta la fila en la lectura, nombrando el elemento.
- **La fila irresoluble de un rollback.** Una imagen anterior no conoce los dos nombres nuevos y descartaría esas condiciones. → Es el fallo seguro ya establecido (D5), con diagnóstico que nombra la fila. La condición no se aplica mal: no se aplica.
- **La invariante del autómata.** `Pm` guarda el autómata y los patrones, y podrían desalinearse. → Solo hay dos constructores **en producción** —`resolve_operator` y `operator_from_row`— y ambos los construyen a la vez a partir del mismo texto.
- **El coste de clonar el autómata.** `Condition` es `Clone` y `Pm` clona su autómata (un `Arc` por dentro, así que la copia es barata). → La clonación ocurre al compilar la regla y al proyectarla, nunca por petición; el `Arc` interno hace que clonar no duplique la tabla.

## Migración

**Ninguna migración.** La columna `operator` de `rule_conditions` nació en F2b-1 como `TEXT NOT NULL DEFAULT '@rx'` y admite texto libre; F2b-3 y F2c-1 la abrieron a `@truthy` y a los seis operadores de cadena sin migrar. Los dos nombres nuevos caben en la misma columna, y las reglas ya almacenadas conservan `@rx`/`@truthy` y se leen igual. El rollback se hace revirtiendo la imagen, y las filas con operadores nuevos se descartan con diagnóstico (D5).

## Open Questions

Ninguna que afecte a las specs ni al plan. Dos decisiones quedan **tomadas** y documentadas arriba, por si se quieren revisar al aprobar el change:

1. **Los elementos vacíos de `@pm` se descartan, no anulan la condición.** La alternativa —la regla conservadora de `@within`, donde un elemento vacío anula la condición entera— haría que un `@pm` con un espacio de más **no casara nunca**, en silencio. Se elige descartar porque el separador de `@pm` es el espacio —invisible y fácil de duplicar—, y descartar no puede fallar abierto; el caso que sí fallaría abierto (no quedar ningún elemento) se rechaza.
2. **`@ipMatch` es válido sobre cualquier colección de texto**, no solo sobre `ip_address`, como en Coraza: el valor se parsea como dirección y una colección que no traiga una IP simplemente no casa. Restringirlo a `ip_address` añadiría una entrada a la tabla de validación sin ganar seguridad.

## Limitación de OpenSpec y archivo del change

El delta de `rules` **renombra** un escenario del requisito del diálogo: el escenario «El selector ofrece los siete operadores y una fila nueva trae `@rx`» pasa a «El selector ofrece el catálogo de operadores y una fila nueva trae `@rx`», **sin cifra**, para que no vuelva a caducar cuando el catálogo crezca.

OpenSpec **no admite renombrados de escenario** dentro de un bloque `MODIFIED`: su validador compara los nombres de los escenarios de la spec destino con los del delta y reporta el nombre ausente como un error —`MODIFIED "…" omits scenario(s) the current spec still has: …`—, y el `archive` bloquea con el mismo error. No existe un bloque `RENAMED` para escenarios —solo para requisitos—, y declarar el requisito como `REMOVED`+`ADDED` para poder renombrar el escenario reordenaría la spec sin ganar nada.

**Decisión (revisada):** el escenario se **renombra**, pero en **dos pasos**, porque el rechazo no vive en el validador sino en la fusión de specs del `archive` (verificado con OpenSpec 1.13.2: `--no-validate` NO lo evita): 1) el delta conserva el **nombre original** del escenario en el bloque MODIFIED —con su contenido actualizado a los nueve—, de modo que `diffScenarioNames` no encuentra nombres ausentes y el `archive --yes` fusiona limpio; 2) **tras archivar**, un commit directo a `openspec/specs/rules/spec.md` renombra el header al definitivo «El selector ofrece el catálogo de operadores y una fila nueva trae `@rx`» (la edición manual de specs sólo está prohibida con un change activo; tras el archive es mantenimiento legítimo). La alternativa —archivar con el nombre «siete» y no renombrar— dejaría el nombre contradiciendo su propio contenido de forma permanente.
