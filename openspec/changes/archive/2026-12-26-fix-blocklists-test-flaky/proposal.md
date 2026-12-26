# Proposal: fix-blocklists-test-flaky

## Why

El job **Frontend (React + TypeScript)** de CI falló de forma intermitente (PR #172, run
`51930951604`) con un error no capturado en `src/pages/admin/blocklists_page.test.tsx`, pese a que
los 190 tests pasaban:

```
Uncaught Exception: ReferenceError: window is not defined
  react-dom-client.development.js:19555 (schedulerEvent = window.event)
  Immediate.performWorkUntilDeadline (scheduler → setImmediate)
```

Causa: los spies `vi.spyOn(message, "warning" | "error" | "success")` **llaman a la implementación
real**. `antd` v6 renderiza cada toast en un root React propio (`@rc-component/util` `render()`) y
`useNoticeTimer` mantiene un bucle de `requestAnimationFrame` durante `duration * 1000` ms (3000 ms
por defecto). El cierre pasa por una animación de salida de `rc-motion` que en jsdom **no termina** (no hay `transitionend`/`animationend`), así que el aviso no se desmonta y su bucle rAF sigue vivo.
Cuando vitest destruye el entorno jsdom, el siguiente callback del scheduler de React (que usa
`setImmediate`) lee `window.event` → `ReferenceError: window is not defined`. Además
`message.loading(..., 0)`, que llama el componente en cada refresh, también crea un portal real.

## What Changes

- `frontend/src/pages/admin/blocklists_page.test.tsx`:
  - `beforeEach`: spies de `message.warning`, `message.error`, `message.success` y `message.loading`
    con `.mockReturnValue(silentMessage)` (no-op). Los tests solo afirman sobre los argumentos de
    llamada, no sobre el DOM del toast.
  - Nuevo test de regresión determinista: tras un refresh fallido no debe existir el contenedor
    `.ant-message` en el DOM.
  - `afterEach`: envolver `resetAntdPortals()` + `cleanup()` en `act()` y drenar el scheduler de
    React (`setTimeout(0)` + `setImmediate`) antes de restaurar mocks.
- `frontend/src/test/setup.ts`: `afterAll` global que drena el scheduler (3 vueltas de
  `setTimeout(0)` + `setImmediate`) como red de seguridad para cualquier fichero de test.

Sin cambios en código de producción ni en dependencias. Test-only: no hay cambio de comportamiento
de la aplicación (`skip_specs: true`).

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

(none)

Test-only; `.openspec.yaml` lleva `skip_specs: true`.

## Impact

- **Ficheros:** `frontend/src/pages/admin/blocklists_page.test.tsx`, `frontend/src/test/setup.ts`.
- **Producción (`backend/`, `frontend/src/**` no-test):** sin cambios.
- **Riesgo:** bajo. Los asserts de `message` siguen funcionando (los spies registran las llamadas).