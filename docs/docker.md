# Docker: build, compose, sockets y variables de entorno

> Contenido extraído **literalmente** de `AGENTS.md`. Las reglas duras de despliegue (`tty: true`
> prohibido, `group_add` y montajes de socket) siguen además en linea en `AGENTS.md`.

### Docker

### Multi-stage build

1. **backend-builder**: `rust:alpine3.23` — compila el backend Rust
2. **frontend-builder**: `node:22-alpine` — build del frontend con pnpm
3. **runtime**: `alpine:3.23` — copia binario + static + migrations, expone puerto 3000

#### compose.yml

- Imagen: `ghcr.io/atareao/shuul`
- Volúmenes: `data` (SQLite), `geo` (MaxMind, external). Para el pipeline Jail, según el transporte: `/var/run/docker.sock:/var/run/docker.sock:ro` (modo A, API de Docker por socket; `:ro` **no** limita la API, el socket es un canal de comunicación), nada (modo B, proxy TCP en red interna) o `/run/systemd/journal:/run/systemd/journal:ro` si se mantiene el backend de gatewayd (se monta el directorio, no el fichero, para sobrevivir a la recreación del socket por systemd)
- `group_add`: obligatorio para leer un socket, porque la imagen corre como `app` (uid 1000, `USER app` en el `Dockerfile`), **no como root**; sin el grupo suplementario `connect()` falla con `EACCES`. Con gatewayd: `${JOURNALD_GROUP:-systemd-journal}` (socket `root:systemd-journal 0660`). Con la API de Docker por socket (modo A): el **gid numérico** del grupo `docker` del host (`getent group docker`; en el host de referencia `999`, distinto del `101` de `systemd-journal`) — **nunca hardcodearlo**. Se fija al **crear** el contenedor: cambiarlo exige `--force-recreate`, no `restart`. Docker resuelve el nombre del grupo contra el host, pero Podman lo resuelve contra la imagen (`alpine` no tiene el grupo) y falla al crear el contenedor: en Podman hay que dar el gid numérico. El modo B (proxy) no necesita `group_add` alguno
- Red: `proxy` (external, para Traefik). Sin `extra_hosts`: el socket (gatewayd o Docker) no lo necesita y el proxy TCP del modo B vive en una red interna
- Healthcheck: `curl -f http://localhost:3000/api/v1/health/` cada 60s
- Labels Traefik: router rule, entrypoint https, loadbalancer port 3000

#### Variables de entorno producción

| Variable | Requerida | Descripción |
|---|---|---|
| `SECRET` | ✅ | JWT signing secret |
| `OIDC_ISSUER_URL` | ✅ | URL del proveedor OIDC |
| `OIDC_CLIENT_ID` | ✅ | Client ID |
| `OIDC_CLIENT_SECRET` | ✅ | Client secret |
| `OIDC_REDIRECT_URL` | ❌ | Callback URL |
| `DATABASE_URL` | ❌ | SQLite path (default: sqlite:///app/data/shuul.db?mode=rwc) |
| `PORT` | ❌ | Puerto (default: 3000) |
| `MAXMIND_DB_PATH` | ❌ | Ruta a GeoIP database |
| `RUST_LOG` | ❌ | Nivel de log |
| `SHUUL_DOCKER_SOCKET` | ❌ | Path del socket de Docker (default: sin definir). Activa la **API de Docker** por `AF_UNIX`; **máxima prioridad** del transporte. En `compose.yml` modo A: `/var/run/docker.sock` |
| `SHUUL_DOCKER_URL` | ❌ | URL base de un **proxy** de la API de Docker (default: sin definir). Activa la **API de Docker** por TCP; `tcp://` es sinónimo de `http://`. Sólo se usa si `SHUUL_DOCKER_SOCKET` no está definida; un path base en la URL se ignora (y se avisa con `warn!`) |
| `SHUUL_DOCKER_CONTAINER` | ❌ | Contenedor cuyos access logs se leen. Si falta o está en blanco, cae en `SHUUL_JOURNALD_CONTAINER`; si tampoco, `traefik` |
| `SHUUL_JOURNALD_SOCKET` | ❌ | Path del socket de gatewayd (default: sin definir). Backend de **menor prioridad** que la API de Docker. Si está definida y no vacía **tiene prioridad** sobre `SHUUL_JOURNALD_URL`. En `compose.yml`: `/run/systemd/journal/gatewayd.sock` |
| `SHUUL_JOURNALD_URL` | ❌ | URL base de un gatewayd por TCP (default: `http://localhost:19531`); `tcp://` es sinónimo de `http://`. Sólo se usa si ni `SHUUL_DOCKER_*` ni `SHUUL_JOURNALD_SOCKET` están definidas |
| `SHUUL_JOURNALD_CONTAINER` | ❌ | Contenedor cuyos access logs se leen (default: `traefik`). Fallback de `SHUUL_DOCKER_CONTAINER` |

Precedencia del transporte del `JournaldReader`: `SHUUL_DOCKER_SOCKET` → `SHUUL_DOCKER_URL` → `SHUUL_JOURNALD_SOCKET` → `SHUUL_JOURNALD_URL` → `http://localhost:19531`. Un valor en blanco cuenta como no definido; dentro de cada backend el socket gana a su URL y se avisa con un `warn!`. Pasar del modo A (socket) al modo B (proxy) —o al revés— es cambiar dos variables y un bloque del `compose.yml`: **nunca recompilar**. El modo TCP de gatewayd sólo hace falta para un gatewayd remoto o cuando no se puede montar el socket; con gatewayd en el mismo host requiere `extra_hosts: host.docker.internal:host-gateway` y exponer `19531` únicamente a la subred del bridge.
