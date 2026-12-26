# Design: fix-blocklists-test-flaky

## Context

- React 19 + scheduler 0.28 en Node/jsdom usan `setImmediate` (`Immediate.performWorkUntilDeadline`);
  el callback de commit lee `window.event` (`react-dom-client.development.js:19555`).
- `antd` v6 `message` estático monta su propio root React vía `@rc-component/util` `render()`; cada
  aviso ejecuta `useNoticeTimer` (`@rc-component/notification/es/hooks/useNoticeTimer.js`), un bucle
  `raf(step)` de `durationMs` (3000 ms por defecto). Solo se cancela en el cleanup del `useEffect`
  (es decir, al desmontar).
- `rc-motion` no recibe `transitionend`/`animationend` en jsdom (documentado en
  `frontend/src/pages/admin/templates_page.test.tsx`), así que la salida de un toast/modal no
  completa y el componente no se desmonta.
- Conclusión: un `message.warning/error/success` real en un test deja un bucle rAF vivo; si el
  fichero termina antes de que pare, el callback pisa `window` cuando jsdom ya no existe.
- No se pudo reproducir el fallo en local (15 ejecuciones aisladas del fichero, 12 concurrentes,
  3 de la suite completa, 3 con `taskset -c 0,1`, con node 22.23.5 y 24.22.3 → 0 errores). Es una
  carrera rara (CI carga 4 cores con 17 workers); la causa se estableció por análisis estático y
  por la traza del fallo de CI.

## Goals / Non-Goals

**Goals:**
- Eliminar el trabajo pendiente (portales + bucle rAF de `message`) al finalizar cada test de
  `blocklists_page.test.tsx`.
- Drenar el scheduler de React antes de que vitest destruya jsdom.
- Test de regresión determinista (sin depender de la carrera).

**Non-Goals:**
- Reestructurar `blocklists_page.tsx` ni su `Modal.confirm` (los tests pulsan el botón OK del portal).
- Cambiar la configuración de vitest, dependencias o versiones.
- Mockear `rc-motion` globalmente.

## Decisions

1. **Spies no-op para `message`** (`mockReturnValue(silentMessage)`), incluido `loading`: los tests
   solo comprueban `toHaveBeenCalledWith(...)`, no el DOM del toast. Elimina portales y timers.
   - Alternativa descartada: limpiar el DOM a mano (ya se hacía con `resetAntdPortals`) — no cancela
     el bucle rAF del root React de antd.
   - Alternativa descartada: mockear `useNoticeTimer`/`rc-motion` globalmente — más invasivo y
     afecta a la app en otros tests.
2. **Drenaje del scheduler** en `afterEach` con `act()` + `setTimeout(0)` + `setImmediate`, y
   `afterAll` global en `setup.ts` (3 vueltas). Coste despreciable (los ficheros corren en paralelo).
3. **Test de regresión**: tras un refresh fallido, `document.querySelector(".ant-message")` debe ser
   `null`. Hoy (spies con implementación real) falla ⇒ RED reproducible; con los spies no-op pasa ⇒
   GREEN. No depende de reproducir la carrera.
4. `silentMessage` se tipa como `ReturnType<typeof message.warning>` (callable + `PromiseLike<boolean>`)
   con un cast documentado, porque el componente hace `const hide = message.loading(...)` y `hide()`.

## Risks / Trade-offs

- Si en el futuro un test de este fichero necesita el DOM del toast, deberá no silenciar el spy.
- El `afterAll` global añade ~4 ms por fichero (paralelo): inapreciable.
- La causa raíz real del `200` de la SPA para `/api/v1/*` no aplica aquí; fuera de alcance.