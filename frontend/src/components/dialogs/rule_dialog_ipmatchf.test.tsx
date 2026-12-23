import { describe, it, expect, vi, beforeAll, afterEach } from "vitest";
import {
  render,
  screen,
  within,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { UserEvent } from "@testing-library/user-event";
import RuleDialog from "./rule_dialog";
import { DialogModes } from "@/common/types";

// RED de la tarea 1.6 del change `waf-ipmatchf-ip-lists` (F2c-t).
//
// Escenario del delta `ip-lists` («El editor ofrece `@ipMatchF` con selector de
// lista»):
//   GIVEN el editor de condiciones en modo avanzado
//   WHEN  se elige el operador `@ipMatchF`
//   THEN  el campo de patrón SHALL ser un selector con los nombres de las listas
//         existentes (no un Input libre)
//   AND   NO SHALL permitirse guardar sin lista elegida
//
// Este fichero es el contrato en RED: hoy `@ipMatchF` no está en
// `CONDITION_OPERATORS`, así que no aparece en el selector de operador y
// `chooseOperator` no lo encuentra —los dos tests fallan antes de llegar a las
// aserciones del selector de lista—. Se implementa en la tarea 2.8.
//
// Contrato que fija este test (lo consume la implementación):
// - El selector de lista se localiza por su nombre accesible `IP List` (la clave
//   de traducción literal, porque `t` es la identidad).
// - Su desplegable se puebla con los `name` de las listas que devuelve
//   `GET /api/v1/ip-lists` (`{ data: [{ id, name, … }] }`, la misma forma que el
//   resto de listados del diálogo).
// - Sin lista elegida, guardar se bloquea y la fila se señala con un `alert` cuyo
//   texto es la clave literal `This IP list is required` —en la línea de
//   `This pattern is required` y `This key is required`—.

// El diálogo compone sus URLs con `BASE_URL`; se sustituye por un valor fijo
// para que el test no dependa del entorno (mismo habilitador que
// `rule_dialog_conditions.test.tsx`).
vi.mock("@/constants", () => ({
  BASE_URL: "http://localhost:3000",
}));

// antd necesita ResizeObserver y matchMedia en jsdom.
beforeAll(() => {
  class ResizeObserverStub {
    observe(): void {}
    unobserve(): void {}
    disconnect(): void {}
  }
  (globalThis as unknown as { ResizeObserver: unknown }).ResizeObserver =
    ResizeObserverStub;
  Object.defineProperty(window, "matchMedia", {
    writable: true,
    value: (query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addListener: () => {},
      removeListener: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => false,
    }),
  });
});

/** Cuerpo que el diálogo envía a `POST`/`PATCH /api/v1/rules`. */
interface RuleBody {
  conditions?: unknown[];
  [key: string]: unknown;
}

/** Forma mínima del `fetch` sustituido: importan las opciones de cada llamada. */
interface FetchStub {
  mock: { calls: Array<[RequestInfo | URL, RequestInit?]> };
}

/** Respuesta del API de listas: dos listas con nombres únicos. */
const IP_LISTS_RESPONSE = {
  data: [
    {
      id: 1,
      name: "blocklist",
      description: "Direcciones bloqueadas",
      created_at: "2026-01-01T00:00:00Z",
      updated_at: "2026-01-01T00:00:00Z",
    },
    {
      id: 2,
      name: "tor-blocklist",
      description: "",
      created_at: "2026-01-01T00:00:00Z",
      updated_at: "2026-01-01T00:00:00Z",
    },
  ],
};

/**
 * Sustituye `fetch` por un doble URL-aware: el endpoint de listas responde con
 * `IP_LISTS_RESPONSE` —los nombres que ha de poblar el selector— y el resto
 * responde 200 con un cuerpo vacío, como el `stubFetch` de
 * `rule_dialog_conditions.test.tsx`.
 */
function stubFetch(): FetchStub {
  const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
    // El método no cambia la respuesta del doble; se referencia para conservar
    // la firma con el segundo argumento —donde viajan los cuerpos de escritura—
    // sin que el linter lo tome por un parámetro muerto.
    void init;
    const url = typeof input === "string" ? input : String(input);
    if (url.includes("/api/v1/ip-lists")) {
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => IP_LISTS_RESPONSE,
      });
    }
    return Promise.resolve({ ok: true, status: 200, json: async () => ({}) });
  });
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

/** Cuerpos JSON de las peticiones de escritura registradas por el `fetch`. */
function ruleBodies(fetchStub: FetchStub, method: "POST" | "PATCH"): RuleBody[] {
  return fetchStub.mock.calls
    .filter(([, init]) => init?.method === method)
    .map(([, init]) => JSON.parse((init as RequestInit).body as string) as RuleBody);
}

/** Abre el diálogo de regla en modo creación. */
function renderCreateDialog(): void {
  render(
    <RuleDialog
      dialogMode={DialogModes.CREATE}
      selectedItem={undefined}
      handleCloseDialog={() => {}}
      endpoint="rules"
      t={(key: string) => key}
    />,
  );
}

/** Pulsa la pestaña «Conditions». */
async function openConditionsTab(user: UserEvent): Promise<void> {
  await user.click(await screen.findByRole("tab", { name: /conditions/i }));
}

/** Cambia a modo avanzado pulsando la etiqueta visible de la opción. */
async function switchToAdvanced(user: UserEvent): Promise<void> {
  await user.click(screen.getByText("Advanced"));
}

/** La lista de condiciones: contenedor con rol `list` y nombre accesible. */
function conditionsList(): HTMLElement {
  return screen.getByRole("list", { name: "Conditions" });
}

/** Las filas de la lista de condiciones. */
function conditionRows(): HTMLElement[] {
  return within(conditionsList()).queryAllByRole("listitem");
}

/**
 * El desplegable abierto de un `Select` de antd, detectado por aparición tras click.
 *
 * En entorno de test (jsdom) antd no cierra el dropdown anterior al abrir otro,
 * así que hay varios `.ant-select-dropdown` visibles a la vez. Para elegir el
 * correcto, capturamos los dropdowns existentes *antes* del click y esperamos
 * a que aparezca uno *nuevo* con un `listbox` dentro.
 */
async function openDropdown(
  user: UserEvent,
  combobox: HTMLElement,
  label: string,
): Promise<HTMLElement> {
  // Capturar dropdowns existentes antes del click
  const before = new Set(document.querySelectorAll<HTMLElement>(".ant-select-dropdown"));
  await user.click(combobox);
  // Esperar a que exista un dropdown que no estuviera antes y tenga listbox
  const dropdown = await waitFor(() => {
    const after = document.querySelectorAll<HTMLElement>(".ant-select-dropdown");
    for (const d of after) {
      if (!before.has(d)) {
        const listbox = d.querySelector('[role="listbox"]');
        if (listbox) {
          return d;
        }
      }
    }
    throw new Error(`${label} dropdown not found`);
  });
  return dropdown;
}

/** Elige la opción `name` en el selector de operador de la fila. */
async function chooseOperator(
  user: UserEvent,
  row: HTMLElement,
  name: string,
): Promise<void> {
  const combobox = within(row).getByRole("combobox", { name: "Operator" });
  const dropdown = await openDropdown(user, combobox, "Operator");
  await user.click(within(dropdown).getByTitle(name));
}

/** El desplegable abierto del selector de lista de la fila. */
async function openIpListDropdown(
  user: UserEvent,
  row: HTMLElement,
): Promise<HTMLElement> {
  const combobox = within(row).getByRole("combobox", { name: "IP List" });
  return openDropdown(user, combobox, "IP List");
}

describe("RuleDialog: el operador `@ipMatchF` con selector de lista (F2c-t)", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("al elegir `@ipMatchF` el patrón es un selector con los nombres de las listas, no un Input libre", async () => {
    const user = userEvent.setup();
    stubFetch();

    renderCreateDialog();
    await openConditionsTab(user);
    await switchToAdvanced(user);
    await user.click(screen.getByRole("button", { name: "Add condition" }));

    const rows = conditionRows();
    expect(rows).toHaveLength(1);

    // WHEN se elige `@ipMatchF` en el selector de operador de la fila.
    await chooseOperator(user, rows[0], "@ipMatchF");

    // THEN el campo de patrón es un selector de lista (nombre accesible
    // `IP List`), no un Input de patrón libre.
    await waitFor(() =>
      expect(
        within(conditionRows()[0]).getByRole("combobox", { name: "IP List" }),
      ).toBeInTheDocument(),
    );
    expect(
      within(conditionRows()[0]).queryByRole("textbox", { name: "Pattern" }),
    ).toBeNull();

    // Y su desplegable se puebla con los nombres de las listas existentes.
    const dropdown = await openIpListDropdown(user, conditionRows()[0]);
    const options = within(dropdown)
      .getAllByRole("option")
      .map((option) => option.textContent);
    expect(options).toContain("blocklist");
    expect(options).toContain("tor-blocklist");
  });

  it("no se puede guardar sin lista elegida", async () => {
    const user = userEvent.setup();
    const fetchMock = stubFetch();

    renderCreateDialog();
    await openConditionsTab(user);
    await switchToAdvanced(user);
    await user.click(screen.getByRole("button", { name: "Add condition" }));
    await chooseOperator(user, conditionRows()[0], "@ipMatchF");

    // No se elige ninguna lista: se intenta confirmar.
    await user.click(screen.getByRole("button", { name: "Ok" }));

    // El diálogo impide guardar: no viaja ninguna petición de escritura...
    expect(ruleBodies(fetchMock, "POST")).toHaveLength(0);
    expect(ruleBodies(fetchMock, "PATCH")).toHaveLength(0);
    // ...y señala la fila pendiente con un mensaje accesible.
    await waitFor(() =>
      expect(within(conditionRows()[0]).getByRole("alert")).toHaveTextContent(
        "This IP list is required",
      ),
    );
  });
});
