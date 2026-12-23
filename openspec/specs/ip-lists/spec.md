# ip-lists Specification

## Purpose
TBD - created by archiving change waf-ipmatchf-ip-lists. Update Purpose after archive.

## Requirements

### Requirement: Las listas de IPs se persisten y son reutilizables

Las listas de IPs SHALL persistirse en la tabla `ip_lists` (nombre único no vacío, descripción) con sus entradas en `ip_list_entries` (una red por fila). Cada entrada SHALL ser una dirección o un rango CIDR en notación válida; una entrada que no parsee como red SHALL rechazarse en la escritura. Una dirección sin máscara SHALL equivaler a la máscara completa, como en `@ipMatch`. El nombre SHALL ser único.

#### Scenario: Se crea una lista con entradas CIDR

- **GIVEN** una petición de creación con nombre `blocklist` y entradas `10.0.0.0/8` y `192.168.1.100`
- **THEN** la lista SHALL persistirse y cada entrada SHALL canonizarse (`192.168.1.100` → `192.168.1.100/32`)

#### Scenario: Una entrada que no es una red se rechaza

- **GIVEN** una petición con la entrada `192.168.999.999`
- **THEN** la API SHALL responder 400 y la lista NO SHALL persistirse

#### Scenario: El nombre de una lista es único

- **GIVEN** una lista existente llamada `blocklist`
- **WHEN** se intenta crear otra con el mismo nombre
- **THEN** la API SHALL responder 400

### Requirement: La API gestiona el ciclo de vida de las listas

La API SHALL exponer bajo autenticación JWT el alta, listado, lectura, edición (incluidas sus entradas), borrado y renombrado de listas.

#### Scenario: El CRUD de listas exige autenticación

- **GIVEN** una petición sin token válido a `/api/v1/ip-lists`
- **THEN** SHALL responder 401

#### Scenario: Una lista referenciada no se puede borrar

- **GIVEN** una regla cuya condición `@ipMatchF` referencia la lista `blocklist`
- **WHEN** se intenta borrar `blocklist`
- **THEN** la API SHALL responder 409 y la lista NO SHALL borrarse

#### Scenario: Renombrar una lista actualiza las reglas que la referencian

- **GIVEN** reglas con `@ipMatchF` sobre la lista `blocklist`
- **WHEN** se renombra la lista a `tor_blocklist`
- **THEN** `ip_lists.name` SHALL cambiar y `rule_conditions.pattern` de esas reglas SHALL pasar a `tor_blocklist`, en la misma transacción

### Requirement: Las listas alimentan el matcheo mediante una instantánea en memoria

El estado de la aplicación SHALL mantener una instantánea en memoria `nombre → conjunto de redes`, cargada al arranque y refrescada en cada cambio de lista. Cada cambio SHALL disparar la recarga de la caché de reglas para que sus condiciones `@ipMatchF` tomen la instantánea nueva.

#### Scenario: Un cambio de lista se refleja en el matcheo

- **GIVEN** una regla con `@ipMatchF` sobre `blocklist`
- **WHEN** se añade `203.0.113.0/24` a `blocklist` y se recibe una petición desde `203.0.113.5`
- **THEN** la condición SHALL casar, sin reinicio

### Requirement: La UI gestiona las listas y las referencia

El frontend SHALL ofrecer la gestión de listas (alta, edición de entradas, borrado, renombrado) y, en el editor de condiciones, el operador `@ipMatchF` con la lista elegida de un selector de las listas existentes.

#### Scenario: El editor ofrece `@ipMatchF` con selector de lista

- **GIVEN** el editor de condiciones en modo avanzado
- **WHEN** se elige el operador `@ipMatchF`
- **THEN** el campo de patrón SHALL ser un selector con los nombres de las listas existentes
- **AND** NO SHALL permitirse guardar sin lista elegida
