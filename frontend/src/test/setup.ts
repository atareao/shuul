import '@testing-library/jest-dom/vitest'
import { afterAll } from 'vitest'

// Issue #175: red de seguridad global. Algunos callbacks pendientes del
// scheduler de React (setImmediate → Immediate.performWorkUntilDeadline) leen
// `window` cuando vitest ya ha destruido jsdom, provocando un
// `ReferenceError: window is not defined` intermitente en CI. Drenamos el
// scheduler unas vueltas al terminar el fichero para que no quede trabajo
// pendiente. (blocklists_page.test.tsx ya drena en su propio afterEach; esto
// cubre el resto de ficheros.)
const drainScheduler = (): Promise<void> =>
  new Promise((resolve) => {
    setTimeout(() => {
      const setImmediateFn = (
        globalThis as { setImmediate?: (cb: () => void) => void }
      ).setImmediate
      if (setImmediateFn) {
        setImmediateFn(() => resolve(undefined))
      } else {
        resolve(undefined)
      }
    }, 0)
  })

afterAll(async () => {
  for (let i = 0; i < 3; i++) {
    await drainScheduler()
  }
})
