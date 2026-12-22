# Design: waf-comparison-and-validation-operators

Decisiones de diseño de F2c-3. La semántica de los 8 operadores está tomada del **código fuente de Coraza** (`internal/operators/` de `corazawaf/coraza`, main a 2026-12-18), no de la web: `gt.go`/`ge.go`/`lt.go`/`le.go`/`eq.go` (`compare_integers.go`, atoi + comparación entera) y `validate_byte_range.go`/`validate_url_encoding.go`/`validate_utf8_encoding.go`.

## D1. Representación de las variantes

- **Comparadores:** una variante por operador con el umbral ya resuelto: `Gt(i64)`, `Ge(i64)`, `Lt(i64)`, `Le(i64)`, `Eq(i64)`. Se descartó la agrupación `NumericCmp{cmp, threshold}`: el `match` de `condition_matches` gana linealidad, `pattern()` trivial, y el JSON serializa como hoy (nombre + patrón) sin forma intermedia.
- **`@validateByteRange`:** `ValidateByteRange(Vec<(u8, u8)>)` — rangos cerrados `[min, max]` ya parseados y ordenados tal como se escribieron. El patrón canónico se reconstruye uniéndolos por coma sin espacios.
- **`@validateUrlEncoding` / `@validateUtf8Encoding`:** variantes sin estado (`ValidateUrlEncoding`, `ValidateUtf8Encoding`), como `Truthy`/`UnconditionalMatch`: patrón vacío siempre.

## D2. Comparadores: enteros estrictos, divergencia deliberada con el atoi de Coraza

Coraza compara con semántica `atoi`: espacios y signo al principio, dígitos hasta el primer no-dígito, y la basura coererciona a **0**. En shuul eso sería un fallo de seguridad: `@lt 5` casaría con cualquier texto no numérico (atoi → 0 < 5). Decisión:

- **Patrón:** en `compile`, parseo **estricto** — espacios recortados, signo opcional, solo dígitos después — a `i64`. Irresoluble → **400**. Overflow de `i64` → **400** (Coraza empata por dígitos; shuul lo rechaza: más simple y fail-safe).
- **Valor:** en `condition_matches`, el mismo parseo estricto sobre el valor transformado. No parseable → **no casa** + `debug!` con colección y regla. Coherente con el fail-safe de `@ipMatch` y del resto del motor.
- **Comparación:** entera (`i64`), nunca lexicográfica ni flotante. `@eq` compara como número (`010` == `10`) y convive con `@streq` (cadena: `010` ≠ `10`).
- **Canonicidad:** el patrón persistido es `i64::to_string()` del valor parseado (` 100 ` → `100`, `+5` → `5`, `-0` → `0`); round-trip estable.

## D3. Validadores: detectores de violación (semántica Coraza exacta)

Los tres **casan cuando el valor trae el defecto**:

- `@validateByteRange`: casa si **algún byte** del valor está fuera de los rangos permitidos del patrón. Patrón: lista de tokens `n` o `min-max` (`0 ≤ min ≤ max ≤ 255`) separados por comas; se permite espacio antes/después de cada coma y se canoniza sin ellos. Compile: lista vacía, token mal formado, `min > max` o fuera de 0-255 → **400**.
- `@validateUrlEncoding`: casa si hay un `%` no seguido de **exactamente dos** dígitos hexadecimales. Patrón **vacío** obligatorio.
- `@validateUtf8Encoding`: casa si los bytes del valor no son UTF-8 válido. Patrón **vacío** obligatorio.

**Nota de implementación (UTF-8):** los valores del motor son `&str`/`String`, que Rust garantiza UTF-8. `@validateUtf8Encoding` opera sobre la representación de bytes del valor; si la pipeline entrega texto ya garantizado, el validador nunca casará por construcción. Se documenta como limitación conocida (no se inventa una fuente de bytes crudos en F2c-3): su valor real aparece cuando colecciones binarias existan. El spec lo redacta sobre «los bytes del valor», que es verdad en ambos casos.

## D4. Colección ausente, is_tor y evidencia

- **Colección ausente:** el brazo anterior al operador rige (contrato vigente): neutral, fail-open, no impide el match. Ningún validador ni comparador lo cambia.
- **`is_tor`:** los 8 nuevos son de texto/bytes: sobre `is_tor` → **400** en compile y **descarte con diagnóstico** en lectura (extiende la cláusula vigente de operadores de cadena/`@pm`/`@ipMatch`). Defensa en profundidad: si una fila incoherente se evaluara, no casaría.
- **Evidencia:** contrato común sin cambios — solo cuando la condición casa **y** su pipeline no está vacía, con el valor transformado bajo la clave de la colección.

## D5. Frontend

- `ConditionOperator` añade los 8 nombres; `EditableConditionOperator = Exclude<ConditionOperator, "@truthy">` → **diecisiete** editables (18 en total con `@truthy`). `CONDITION_OPERATORS` gana los 8 tras `@ipMatch`, con `@rx` como defecto.
- Campo de patrón: entero para los comparadores, lista `n`/`min-max` separada por comas para `@validateByteRange`; **oculto** para `@validateUrlEncoding`/`@validateUtf8Encoding` (mismo mecanismo que `@unconditionalMatch`: se envía patrón vacío).
- La validación cliente replica los 400 del backend (entero estricto, rangos 0-255 y `min ≤ max`, patrón vacío en los validadores de codificación) para señalar la fila pendiente sin esperar al servidor.
- **Modo simple intacto:** `project()` sigue produciendo solo `@rx`/`@truthy`; la inferencia simple/avanzado no cambia.

## D6. Persistencia

Sin migración: la columna `operator` de `rule_conditions` ya es texto libre. Grafía canónica = `Operator::name()`; patrón canónico = el de D2/D3. `operator_from_row` es el único lector y descarta con diagnóstico lo irresoluble (patrón no entero en comparadores, token mal formado en `@validateByteRange`, patrón no vacío en los validadores de codificación, operador desconocido).

## Limitaciones de OpenSpec

- El rename post-archive de escenarios (patrón de F2c-2) no se prevé necesario: este change no renombra escenarios existentes; solo extiende enumeraciones y añade escenarios nuevos a requirements MODIFIED.
- `@validateUtf8Encoding` es hoy mayormente declarativo (D3): se entrega completo en contrato y UI, con su efecto real atado a futuras colecciones binarias.
