# PLAN-006 — Flaky CI: unhandled error en blocklists_page.test.tsx (window is not defined)

**Issue:** #175 "Flaky CI: unhandled error en blocklists_page.test.tsx (window is not defined)"
**Change OpenSpec:** `openspec/changes/archive/2026-12-26-fix-blocklists-test-flaky/`
**Rama:** `feature/175-blocklists-test-flaky` (base `develop`)
**Status:** COMPLETADO
**Fecha:** 2026-12-26

## Resumen

El job Frontend de CI falla de forma intermitente con `ReferenceError: window is not defined` en el scheduler de react-dom, originado en `src/pages/admin/blocklists_page.test.tsx`, aunque los 190 tests pasan.

## Causa raíz (análisis estático + traza de CI)

1. Los spies `vi.spyOn(message, "warning" | "error" | "success")` llaman a la implementación real de antd.
2. Cada `message.*` monta un root React propio (portal) y `useNoticeTimer` corre un bucle de `requestAnimationFrame` de `duration * 1000` ms (3000 ms por defecto).
3. El cierre del aviso pasa por `rc-motion`, que en jsdom no recibe `transitionend`/`animationend` → el aviso no se desmonta → el bucle rAF sigue vivo.
4. Al destruir vitest el entorno jsdom, el callback pendiente del scheduler de React (`setImmediate` → `Immediate.performWorkUntilDeadline`) lee `window.event` → `ReferenceError`.

`message.loading(..., 0)` (llamado por el componente en cada refresh) también crea portal real.

## Nota de reproducción

No reproducible en local: 15 ejecuciones aisladas, 12 concurrentes, 3 de la suite completa y 3 con `taskset -c 0,1`, con node 22.23.5 y 24.22.3 → 0 fallos. Es una carrera rara; el test de regresión da un RED determinista (`1 failed | 190 passed` en aislado y en suite).

## Tareas (TDD: RED → GREEN → REFACTOR)

### 0. SDD
- [x] 0.1 `openspec validate fix-blocklists-test-flaky --strict` OK (`skip_specs: true`).
- [x] 0.2 Aprobación explícita del usuario.

### 1. RED
- [x] 1.1 Test determinista al inicio del `describe`: tras un refresh fallido, `document.querySelector(".ant-message")` es `null` (precondición + assert de `message.warning` con `"timeout"`).
- [x] 1.2 RED reproducido en aislado y suite (`1 failed | 190 passed`).

### 2. GREEN
- [x] 2.1 `beforeEach`: spies de `message.warning/error/success/loading` con `.mockReturnValue(silentMessage)` (no-op).
- [x] 2.2 `afterEach`: `act()` + `setTimeout(0)` + `setImmediate` (con fallback) antes de `vi.restoreAllMocks()`.
- [x] 2.3 `frontend/src/test/setup.ts`: `afterAll` global que drena (3 vueltas).
- [x] 2.4 Fichero `11 passed`; suite completa `17 files / 191 tests` sin `Unhandled Errors`.

### 3. REFACTOR
- [x] 3.1 `pnpm run lint` exit 0.
- [x] 3.2 `pnpm run build` OK.
- [x] 3.3 Suite completa ×3 sin errores no capturados.
- [x] 3.4 `@react-reviewer` → OK; corregido el fallback de la promesa de `setImmediate` en `afterEach`.

### 4. Cierre
- [x] 4.1 `openspec archive fix-blocklists-test-flaky --yes`.
- [x] 4.2 `docs/blocklists-test-flaky.md`.
- [x] 4.3 Commit gitmoji + push + PR a `develop` (`Closes #175`).
- [x] 4.4 Plan renombrado a `plans/PLAN-006-ARCHIVED.md`.

## Alcance

- **IN:** `frontend/src/pages/admin/blocklists_page.test.tsx`, `frontend/src/test/setup.ts`, `docs/blocklists-test-flaky.md`, plan/change.
- **OUT:** producción (`frontend/src/**` no-test, `backend/`), dependencias, config de vitest, `Modal.confirm` (los tests dependen de su portal), mock global de `rc-motion`.

## Resultado

- `blocklists_page.test.tsx`: 11/11; suite completa 17 files / 191 tests ×3 sin `Unhandled Errors`.
- `pnpm run lint` exit 0; `pnpm run build` (`tsc -b && vite build`) exit 0.
- `@react-reviewer`: OK; ajuste del fallback de `setImmediate` en `afterEach`.
- Documentación: `docs/blocklists-test-flaky.md`.

## Follow-ups

1. Si otro fichero de test empieza a fallar con el mismo error, aplicar el mismo patrón (spies no-op o test propio), o valorar mock global de `message` en `setup.ts`.
2. El `afterAll` global de `setup.ts` es una red de seguridad, no una cura: si reaparece, buscar timers/raf vivos en el fichero concreto.