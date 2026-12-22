# Tasks: waf-pm-and-ipmatch-operators

## 0. Contexto y dependencias

- [x] 0.1 Rama `feature/waf-pm-and-ipmatch-operators` creada desde `develop` y change `openspec/changes/waf-pm-and-ipmatch-operators/` con `proposal.md`, `design.md`, `specs/rule-matching/spec.md` y `specs/rules/spec.md` escritos y validados.
- [x] 0.2 Declarar `aho-corasick` e `ipnetwork` como dependencias **directas** de `backend/Cargo.toml`. Las dos ya están en `Cargo.lock` —`aho-corasick 1.1.4` como transitiva de `regex` y `ipnetwork 0.21.1` como transitiva de `maxminddb`—, así que el árbol **no crece**: no debe aparecer ninguna caja nueva en `Cargo.lock` ni cambiar ninguna versión. Anotar la versión declarada y la que resuelve `Cargo.lock` para demostrarlo.
- [x] 0.3 Línea base de los gates antes de tocar código: `cargo test` (681 passed / 0 failed / 1 ignored), `cargo clippy --all-targets` (81 avisos), `cargo clippy --lib --bins -- -D warnings` (exit 0), `cargo fmt --check` (exit 0), `npx vitest run` (130 tests en 13 ficheros), `npx tsc -b` (exit 0) y `npx eslint .` (exit 0).
- [x] 0.4 **Alineación de contrato autorizada por este change: `@ipMatch` deja de ser un operador desconocido.** Hay **tres** sitios que hoy lo usan como ejemplo de operador fuera del vocabulario y deben cambiar su ejemplo a un operador que sigue fuera de alcance (`@detectSQLi`, reservado para F5), **sin debilitar ninguna aserción**: `backend/src/models/rule.rs` (test `test_compile_rejects_unknown_operator`, ~línea 3243), `backend/tests/rule_conditions_test.rs` (test `test_unresolvable_operator_row_is_discarded_with_diagnostic`, ~línea 2225, y test `test_advanced_rule_rejects_unknown_operator`, ~línea 2341) y el escenario «Un operador desconocido se rechaza (400)» del delta de `rules`, ya escrito con `@detectSQLi`. La aserción sigue siendo la misma: un operador fuera del vocabulario se rechaza con `400` / se descarta con diagnóstico.

## 1. RED (tests que fallan)

Convención de la casa: escribir los tests **y** el esqueleto mínimo de compilación marcado `// TODO(RED)`, de modo que los tests nuevos fallen **por aserción** y la suite heredada siga verde.

### 1.1 Unitarios del operador (`backend/src/models/condition.rs`)

- [x] 1.1.1 `name()` y `pattern()` cubren las diez variantes: `@pm` y `@ipMatch` devuelven su grafía exacta, y su patrón canónico es, respectivamente, los elementos unidos por **un** espacio y las redes en notación CIDR unidas por coma **sin espacios**.
- [x] 1.1.2 El patrón canónico de `@pm` es **estable**: `curl  wget   nikto` y `curl wget nikto` producen el mismo patrón (`curl wget nikto`).
- [x] 1.1.3 El patrón canónico de `@ipMatch` es **estable**: `10.0.0.0/8, 192.168.1.100` produce `10.0.0.0/8,192.168.1.100/32`.
- [x] 1.1.4 `@pm` es insensible a mayúsculas: el autómata construido desde `Nikto` casa el valor `NIKTO/2.5`.
- [x] 1.1.5 `@ipMatch` casa una dirección dentro de un rango, casa una dirección exacta sin máscara y **no** casa una dirección fuera de todos los rangos ni una de familia distinta.

### 1.2 Unitarios del matcheo (`backend/src/models/rule.rs`)

- [x] 1.2.1 `condition_matches` con `@pm`: casa cuando el valor contiene **alguno** de los patrones y no casa cuando no contiene ninguno.
- [x] 1.2.2 `condition_matches` con `@ipMatch`: casa con la dirección dentro del rango y **no** casa cuando el valor no es una dirección IP resoluble.
- [x] 1.2.3 Los dos operadores respetan el contrato de evidencia: anotan el valor **transformado** bajo la clave de la colección solo cuando la condición casa **y** la pipeline no está vacía; con la pipeline vacía no anotan nada.
- [x] 1.2.4 La colección ausente no casa con ninguno de los dos operadores y emite el `debug!` que la nombra.
- [x] 1.2.5 El modo simple no produce ninguna condición con `@pm` ni con `@ipMatch`: la proyección de los 14 campos y de la columna `is_tor` sigue dando solo `@rx` y `@truthy`.

### 1.3 Validación (`ConditionInput::compile`)

- [x] 1.3.1 `@pm` con una lista de palabras se acepta; con patrón vacío y con patrón de solo espacios se rechaza con `InvalidInput` (400).
- [x] 1.3.2 `@ipMatch` con una lista de direcciones y rangos se acepta; con `192.168.999.999`, con un elemento vacío (`10.0.0.0/8,,172.16.0.0/12`) y con patrón vacío se rechaza con `InvalidInput` (400).
- [x] 1.3.3 `@pm` y `@ipMatch` sobre `is_tor` se rechazan con `InvalidInput` (400).
- [x] 1.3.4 El test `test_compile_rejects_unknown_operator` usa un operador **aún** fuera de alcance (`@detectSQLi`) y sigue afirmando `InvalidInput` (tarea 0.4).

### 1.4 Persistencia y round-trip (`backend/tests/rule_conditions_test.rs`)

- [x] 1.4.1 Una regla avanzada con `@pm` (`curl wget nikto`) y otra con `@ipMatch` (`10.0.0.0/8,172.16.0.0/12`) sobreviven el ciclo escritura-lectura con su nombre canónico y su patrón canónico.
- [x] 1.4.2 El patrón de `@pm` se canoniza al persistir (`curl  wget   nikto` → `curl wget nikto`) y reenviar lo leído persiste lo mismo.
- [x] 1.4.3 El patrón de `@ipMatch` se canoniza al persistir (`10.0.0.0/8, 192.168.1.100` → `10.0.0.0/8,192.168.1.100/32`) y reenviar lo leído persiste lo mismo.
- [x] 1.4.4 Una fila con `@pm` y patrón de solo espacios se **descarta** con diagnóstico; una fila con `@ipMatch` y un elemento irresoluble (`10.0.0.0/8,192.168.999.999`) se **descarta** con diagnóstico; y una fila con un operador desconocido sigue descartándose (tarea 0.4).
- [x] 1.4.5 Los tests `test_unresolvable_operator_row_is_discarded_with_diagnostic` y `test_advanced_rule_rejects_unknown_operator` usan un operador **aún** fuera de alcance (`@detectSQLi`) y siguen afirmando el descarte y el `400`, respectivamente (tarea 0.4).

### 1.5 Frontend

- [x] 1.5.1 `frontend/src/models/rule.test.ts`: `CONDITION_OPERATORS` contiene los nueve operadores editables —`@rx`, `@contains`, `@streq`, `@beginsWith`, `@endsWith`, `@within`, `@unconditionalMatch`, `@pm` y `@ipMatch`— en ese orden, y `ConditionOperator` cubre también `@truthy`.
- [x] 1.5.2 `frontend/src/components/dialogs/rule_dialog_conditions.test.tsx`: el selector de una fila nueva ofrece los **nueve** operadores y sigue trayendo `@rx` por defecto.
- [x] 1.5.3 Una regla cuyas condiciones recibidas llevan `@pm` y `@ipMatch` abre en modo avanzado con la lista sembrada, conservando el operador y el patrón de cada fila.

## 2. GREEN (implementación mínima)

- [x] 2.1 `Operator` gana `Pm { patterns: Vec<String>, matcher: AhoCorasick }` e `IpMatch(Vec<IpNetwork>)`; `name()` y `pattern()` cubren los dos brazos nuevos. Los patrones de `@pm` se guardan junto al autómata porque el autómata **no los expone**.
- [x] 2.2 `resolve_operator` (escritura) y `operator_from_row` (lectura) son los **dos únicos** constructores de `Pm` y de `IpMatch`: construyen el autómata y los patrones a la vez, de modo que la invariante «el autómata reconoce exactamente `patterns`» no puede desalinearse.
- [x] 2.3 `ConditionInput::compile` resuelve los dos operadores con la tabla de la spec: `@pm` exige al menos un elemento tras partir por espacios y descartar los vacíos; `@ipMatch` exige que cada elemento, recortado, parsee como dirección o rango CIDR; y los dos se rechazan sobre `is_tor`.
- [x] 2.4 `condition_matches` decide por operador: `@pm` recorre el autómata sobre el valor transformado (insensible a mayúsculas ASCII) e `@ipMatch` parsea el valor transformado como `IpAddr` y consulta las redes; el valor que no parsea no casa y emite su `debug!`. La evidencia sigue el contrato vigente, sin ramificar por variante.
- [x] 2.5 `write_conditions` persiste el nombre y el patrón canónicos sin cambios: la rama nueva no existe porque ambas cosas las sirve el operador.
- [x] 2.6 El autómata se construye **una sola vez**, al compilar la condición (validación de la escritura o carga de la caché), nunca por petición.
- [x] 2.7 Frontend: `ConditionOperator` pasa a los diez nombres, `EditableConditionOperator` a los nueve y `CONDITION_OPERATORS` gana `@pm` y `@ipMatch`; `operatorRequiresPattern` **no cambia** —los dos exigen patrón— y el campo de patrón sigue siendo el mismo. La inferencia de modo no se toca.
- [x] 2.8 Gates de GREEN: `cargo test` con los tests nuevos en verde y la suite heredada intacta; `cargo check`; `npx vitest run`; `npx tsc -b`.

## 3. REFACTOR + auditoría

- [x] 3.1 `cargo fmt --check` y `cargo clippy --lib --bins -- -D warnings` en exit 0; `cargo clippy --all-targets` sin avisos **nuevos** respecto a la línea base de 0.3.
- [x] 3.2 `npx eslint .` en exit 0, sin `eslint-disable`, sin `any` y sin `@ts-ignore`; sin tocar `eslint.config.js` ni `tsconfig*.json`.
- [x] 3.3 Auditoría de backend con `rust-reviewer`: contrato de los dos operadores, invariante del autómata, fallo seguro de `operator_from_row`, cero cambio en modo simple y contrato de evidencia.
- [x] 3.4 Auditoría de frontend con `react-reviewer`: catálogo de operadores, tipado del operador y de la fila del editor, validación de guardado y ausencia de regresiones en la inferencia de modo.
- [x] 3.5 Cerrar los hallazgos de las dos auditorías y volver a medir los gates de 3.1 y 3.2.

## 4. Documentación

- [x] 4.1 `AGENTS.md`: `Operator` pasa a **diez** variantes y se documentan `@pm` (Aho-Corasick, lista separada por espacios, insensible a mayúsculas ASCII, autómata construido una sola vez, elementos vacíos descartados) y `@ipMatch` (direcciones y rangos CIDR, comas, máscara completa implícita, valor no resoluble no casa). Actualizar la tabla de validación de `ConditionInput::compile`, la lista de filas irresolubles que se descartan en la lectura, el catálogo del selector del diálogo de regla (siete → nueve) y las dependencias directas.
- [x] 4.2 `USER-GUIDE.md` (en inglés): añadir `@pm` y `@ipMatch` a la tabla de *Matching operators* y al texto del editor avanzado, con sus notas de uso (separador de cada uno, insensibilidad a mayúsculas de `@pm`, máscara implícita de `@ipMatch`) y un ejemplo de cuerpo JSON.
- [x] 4.3 `WAF-ROADMAP.md`: marcar `@pm` y `@ipMatch` como entregados y dejar anotado que `@ipMatchF` sigue fuera y que `@gt`, `@ge`, `@lt`, `@le`, `@eq` y los validadores quedan para F2c-3.

## 5. Verificación final y archivo

- [x] 5.1 `cargo test` completo: 0 fallos, con los tests nuevos y la suite heredada en verde.
- [x] 5.2 `cargo clippy --lib --bins -- -D warnings` en exit 0 y `cargo clippy --all-targets` sin avisos nuevos respecto a 0.3.
- [x] 5.3 `cargo fmt --check` en exit 0.
- [x] 5.4 `npx vitest run` con todos los tests en verde, `npx tsc -b` en exit 0 y `npx eslint .` en exit 0.
- [x] 5.5 Comprobar que `Cargo.lock` no gana ninguna caja ni cambia ninguna versión respecto a 0.2: solo se declaran las dos dependencias directas.
- [x] 5.6 `openspec validate waf-pm-and-ipmatch-operators --strict` reporta **cero errores y cero warnings**: el rename del escenario se resolvió conservando el nombre original en el delta y renombrándolo tras archivar (ver `design.md`, «Limitación de OpenSpec y archivo del change»). Verificar además que los títulos `### Requirement:` de los bloques MODIFIED coinciden **exactamente** con los de `openspec/specs/rule-matching/spec.md` y `openspec/specs/rules/spec.md` (`grep -Fxq`).
- [x] 5.7 Marcar todas las tareas y archivar con `openspec archive waf-pm-and-ipmatch-operators --yes` (el delta valida limpio tras conservar el nombre original del escenario en el MODIFIED), y renombrar después el header del escenario en `openspec/specs/rules/spec.md` con un commit de mantenimiento posterior al archive. Comprobar después que las specs destino (`openspec/specs/rule-matching/spec.md` y `openspec/specs/rules/spec.md`) quedan con los bloques actualizados y que el change aparece en `openspec/changes/archive/`.
- [x] 5.8 Commit, push y PR a `develop`, con el change archivado en el mismo PR.
