# Tasks — fix-blocklists-test-flaky (SDD+TDD)

## Legend
- `[ ]` — pendiente, no comenzado
- `[x]` — completado / verde

## 0. Artefactos SDD

- [x] 0.1 `openspec validate fix-blocklists-test-flaky --strict` sin errores (`skip_specs: true`).
- [x] 0.2 Change aprobado por el usuario antes de escribir código/tests.

## 1. Diagnóstico (verificado)

- [x] 1.1 CI run `51930951604` (PR #172): job Frontend falló con `ReferenceError: window is not defined` en `Immediate.performWorkUntilDeadline` originado en `blocklists_page.test.tsx`, con 190/190 tests en verde; `gh run rerun --failed` pasó.
- [x] 1.2 Análisis estático: los spies de `message` llaman a la implementación real → portal propio + bucle `raf` de `useNoticeTimer` (3000 ms) → `rc-motion` no completa la salida en jsdom → no hay unmount → callback pendiente tras destruir jsdom.
- [x] 1.3 Intentos de repro local: 15 ejecuciones aisladas, 12 concurrentes, 3 de la suite completa, 3 con `taskset -c 0,1`, con node 22.23.5 y 24.22.3 → 0 fallos (carrera rara).

## 2. RED (test primero)

- [x] 2.1 Test determinista en `frontend/src/pages/admin/blocklists_page.test.tsx`: `no deja ningún portal .ant-message en el DOM tras un refresh fallido (#175)`, primero en el `describe`, con precondición `.ant-message` nulo y assert de `message.warning` llamado con `"timeout"`.
- [x] 2.2 RED verificado en aislado y suite: `1 failed | 190 passed` por el assert `.ant-message`.

## 3. GREEN

- [x] 3.1 `beforeEach`: spies `message.warning/error/success/loading` con `.mockReturnValue(silentMessage)` (no-op tipado como `ReturnType<typeof message.warning>`).
- [x] 3.2 `afterEach`: `act()` envolviendo `resetAntdPortals()` + `cleanup()` y drenaje con `setTimeout(0)` + `globalThis.setImmediate` (con fallback `resolve()` si no existe).
- [x] 3.3 `frontend/src/test/setup.ts`: `afterAll` global con 3 vueltas de drenaje.
- [x] 3.4 Fichero en verde (`11 passed`); suite completa `17 files / 191 tests` sin `Unhandled Errors`.

## 4. REFACTOR

- [x] 4.1 `pnpm run lint` (`eslint .`) exit 0.
- [x] 4.2 `pnpm run build` (`tsc -b && vite build`) exit 0.
- [x] 4.3 Suite completa repetida 3 veces sin errores no capturados.
- [x] 4.4 `@react-reviewer` → OK (y corregido el fallback de la promesa de `setImmediate` en `afterEach`).

## 5. Verificación

- [x] 5.1 Ningún test de `blocklists_page.test.tsx` monta `.ant-message` (test de 2.1 + `rg` de `spyOn(message`.
- [x] 5.2 `pnpm run build` OK.

## 6. Cierre

- [x] 6.1 `openspec validate fix-blocklists-test-flaky --strict` OK y `openspec archive fix-blocklists-test-flaky --yes`.
- [x] 6.2 `docs/blocklists-test-flaky.md`.
- [x] 6.3 Commit gitmoji en `feature/175-blocklists-test-flaky`, push y PR a `develop` con `Closes #175`.
- [x] 6.4 Marcar `plans/PLAN-006.md` y renombrar a `plans/PLAN-006-ARCHIVED.md`.