import {
  describe,
  it,
  expect,
  vi,
  beforeAll,
  beforeEach,
  afterEach,
} from "vitest";
import { render, waitFor, cleanup, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import BlocklistSourceDialog from "./blocklist_source_dialog";
import { DialogModes } from "@/common/types";
import type { BlocklistSource } from "@/models/blocklist_source";

vi.mock("@/api/blocklistApi", () => ({
  createSource: vi.fn(),
  updateSource: vi.fn(),
}));

vi.mock("@/constants", () => ({
  BASE_URL: "http://localhost:3000",
}));

import { createSource, updateSource } from "@/api/blocklistApi";

const createMock = vi.mocked(createSource);
const updateMock = vi.mocked(updateSource);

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
  window.scrollTo = () => {};
});

const makeSource = (
  overrides: Partial<BlocklistSource> = {},
): BlocklistSource => ({
  id: 1,
  name: "firehol",
  url: "https://example.com/blocklist.txt",
  format: "plain_cidr",
  mode: "enforce",
  enabled: true,
  refresh_interval_secs: 1800,
  last_refresh_at: null,
  last_success_at: null,
  last_error: null,
  entry_count: 0,
  etag: null,
  created_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
  status: "unknown",
  ...overrides,
});

const t = (key: string) => key;

describe("BlocklistSourceDialog", () => {
  beforeEach(() => {
    createMock.mockReset();
    updateMock.mockReset();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("envía el payload con name y url recortados (trim) al crear", async () => {
    createMock.mockResolvedValue({ status: 201, data: makeSource() });
    const handleClose = vi.fn();

    render(
      <BlocklistSourceDialog
        dialogMode={DialogModes.CREATE}
        selectedItem={undefined}
        handleCloseDialog={handleClose}
        t={t}
      />,
    );

    const nameInput = screen.getByTestId("bl-name");
    const urlInput = screen.getByTestId("bl-url");

    await userEvent.type(nameInput, "  firehol  ");
    await userEvent.type(urlInput, "  https://example.com/bl.txt  ");
    await userEvent.click(screen.getByRole("button", { name: "Ok" }));

    await waitFor(() => expect(createMock).toHaveBeenCalledTimes(1));
    expect(createMock.mock.calls[0][0]).toMatchObject({
      name: "firehol",
      url: "https://example.com/bl.txt",
    });
  });

  it("envía el payload recortado (trim) al actualizar", async () => {
    updateMock.mockResolvedValue({ status: 200, data: makeSource() });
    const handleClose = vi.fn();

    render(
      <BlocklistSourceDialog
        dialogMode={DialogModes.UPDATE}
        selectedItem={makeSource({ id: 3, name: "old", url: "https://old.example/x" })}
        handleCloseDialog={handleClose}
        t={t}
      />,
    );

    const nameInput = screen.getByTestId("bl-name");
    const urlInput = screen.getByTestId("bl-url");

    await userEvent.clear(nameInput);
    await userEvent.type(nameInput, "  new name  ");
    await userEvent.clear(urlInput);
    await userEvent.type(urlInput, "  https://new.example/y  ");
    await userEvent.click(screen.getByRole("button", { name: "Ok" }));

    await waitFor(() => expect(updateMock).toHaveBeenCalledTimes(1));
    expect(updateMock.mock.calls[0][0]).toBe(3);
    expect(updateMock.mock.calls[0][1]).toMatchObject({
      name: "new name",
      url: "https://new.example/y",
    });
  });

  it("valida la URL y no llama a la API si es inválida", async () => {
    const handleClose = vi.fn();

    render(
      <BlocklistSourceDialog
        dialogMode={DialogModes.CREATE}
        selectedItem={undefined}
        handleCloseDialog={handleClose}
        t={t}
      />,
    );

    await userEvent.type(screen.getByTestId("bl-name"), "someting");
    await userEvent.type(screen.getByTestId("bl-url"), "ftp://not-http");
    await userEvent.click(screen.getByRole("button", { name: "Ok" }));

    await waitFor(() =>
      expect(document.body.textContent).toContain(
        "URL must be a valid http/https URL",
      ),
    );
    expect(createMock).not.toHaveBeenCalled();
    expect(handleClose).not.toHaveBeenCalled();
  });

  it("exige un nombre no vacío antes de enviar", async () => {
    const handleClose = vi.fn();

    render(
      <BlocklistSourceDialog
        dialogMode={DialogModes.CREATE}
        selectedItem={undefined}
        handleCloseDialog={handleClose}
        t={t}
      />,
    );

    await userEvent.type(screen.getByTestId("bl-name"), "   ");
    await userEvent.type(screen.getByTestId("bl-url"), "https://example.com/x");
    await userEvent.click(screen.getByRole("button", { name: "Ok" }));

    await waitFor(() =>
      expect(document.body.textContent).toContain("Name is required"),
    );
    expect(createMock).not.toHaveBeenCalled();
  });
});
