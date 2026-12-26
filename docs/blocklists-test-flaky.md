# Flaky CI en blocklists_page.test.tsx (`window is not defined`)

## Qué es

Fix del issue [#175](https://github.com/atareao/shuul/issues/175): el job **Frontend (React + TypeScript)** de CI fallaba de forma intermitente con `ReferenceError: window is not defined` en el scheduler de `react-dom` (`Immediate.performWorkUntilDeadline` → `react-dom-client.development.js` `window.event`), originado en `frontend/src/pages/admin/blocklists_page.test.tsx`, aunque los 190 tests pasaban. Solo es test; no cambia código de producción.

## Estado

- **Change OpenSpec:** `openspec/changes/archive/2026-12-26-fix-blocklists-test-flaky/`
- **Plan:** `plans/PLAN-006-ARCHIVED.md`
- **Rama:** `feature/175-blocklists-test-flaky` → PR a `develop` (`Closes #175`)

## Causa raíz

1. `vi.spyOn(message, "warning" | "error" | "success")` **llamaba a la implementación real** de antd.
2. antd v6 `message` estático monta un root React propio (portal `.ant-message`) y cada aviso ejecuta `useNoticeTimer` (`@rc-component/notification`), un bucle `requestAnimationFrame` de `duration * 1000` ms (3000 ms por defecto).
3. `rc-motion` no recibe `transitionend`/`animationend` en jsdom, así que el aviso nunca se desmonta y su bucle rAF sigue vivo.
4. React 19 en Node/jsdom agenda el flush de passive effects con `setImmediate`; cuando vitest destruye jsdom, el callback pendiente lee `window.event` → `ReferenceError: window is not defined`.
5. Además `message.loading(..., 0)` (llamado por el componente en cada refresh) también creaba portal real.

No reproducible en local (15 ejecuciones aisladas del fichero, 12 concurrentes, 3 de la suite completa, 3 con `taskset -c 0,1`, node 22.23.5 y 24.22.3 → 0 fallos). Es una carrera rara (CI con 4 cores y 17 workers); la causa se fijó por análisis estático + la traza del fallo de CI.

## Ficheros implicados

| Fichero | Cambio |
|---|---|
| `frontend/src/pages/admin/blocklists_page.test.tsx` | spies no-op de `message` (`warning/error/success/loading`), test de regresión y `afterEach` con `act()` + drenaje |
| `frontend/src/test/setup.ts` | `afterAll` global con 3 vueltas de drenaje del scheduler |
| `frontend/src/**` no-test, `backend/` | **sin cambios** |

## Cómo funciona

- **Spies no-op:** `beforeEach` hace `vi.spyOn(message, "warning" | "error" | "success" | "loading")` con `.mockReturnValue(silentMessage)` (`silentMessage` tipado como `ReturnType<typeof message.warning>` con cast documentado: es callable y `PromiseLike<boolean>` porque el componente usa `const hide = message.loading(...); hide();`). Los tests solo afirman sobre los argumentos de llamada, así que no se pierde nada y no se monta ningún portal ni bucle rAF.
- **Test de regresión (va primero en el `describe`):** tras un refresh con `status: "failed"`, no debe existir `.ant-message` en el DOM. Va primero porque el holder de antd `message` es module-level: al inicio del fichero no hay ningún `.ant-message` y el assert es determinista. Incluye precondición `expect(document.querySelector(".ant-message")).toBeNull()` y assert de que `message.warning` se llamó con `"timeout"`.
- **Drenaje en `afterEach`:** `await act(async () => { resetAntdPortals(); cleanup(); await setTimeout(0); await setImmediate(...) })` (con fallback `resolve()` si `globalThis.setImmediate` no existe) antes de `vi.restoreAllMocks()`.
- **Red de seguridad global (`src/test/setup.ts`):** `afterAll` con 3 vueltas de `setTimeout(0)` + `setImmediate` para cualquier fichero que deje trabajo pendiente del scheduler.

## Verificación

```bash
cd frontend
pnpm vitest run src/pages/admin/blocklists_page.test.tsx   # 11 passed
pnpm vitest run                                            # 17 files / 191 tests, sin Unhandled Errors
pnpm run lint                                              # exit 0
pnpm run build                                             # exit 0
```

RED reproducible antes del fix: `1 failed | 190 passed` por el assert `.ant-message` (en aislado y en suite). Suite completa repetida 3 veces en verde sin `Unhandled Errors`.

## Decisiones

- **Silenciar `message` en vez de limpiar el DOM:** `resetAntdPortals()` elimina nodos pero no cancela el bucle rAF del root React de antd (y al desprender `.ant-message` del DOM el holder lo reutiliza desprendido, volviendo el assert vacío).
- **`act()` + `setTimeout(0)` + `setImmediate`:** drena los passive effects del scheduler mientras jsdom sigue vivo. `afterAll` global como red de seguridad (coste ~4 ms por fichero, en paralelo).
- **Alcance test-only, `skip_specs: true`:** no hay cambio de comportamiento de la aplicación.

## Follow-ups

1. Si otro fichero de test falla con el mismo error, aplicar el mismo patrón (spies no-op o su propio drenaje) o valorar mock global de `message` en `setup.ts`.
2. `afterAll` de `setup.ts` es una red de seguridad, no una cura: si reaparece el fallo, buscar timers/rAF vivos en el fichero concreto.