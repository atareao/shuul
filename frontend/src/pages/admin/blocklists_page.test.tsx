import { describe, it, expect, vi, beforeAll, beforeEach, afterEach } from "vitest";
import { render, waitFor, cleanup } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { message, Modal } from "antd";
import { InnerPage } from "./blocklists_page";
import type { BlocklistSource } from "@/models/blocklist_source";
import type Response from "@/models/response";

vi.mock("@/common/utils", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/common/utils")>();
  return { ...actual, loadData: vi.fn() };
});

vi.mock("@/api/blocklistApi", () => ({
  fetchSources: vi.fn(),
  refreshSource: vi.fn(),
  deleteSource: vi.fn(),
  createSource: vi.fn(),
  updateSource: vi.fn(),
}));

vi.mock("@/constants", () => ({
  BASE_URL: "http://localhost:3000",
}));

import { loadData } from "@/common/utils";
import { refreshSource, deleteSource } from "@/api/blocklistApi";

const loadDataMock = vi.mocked(loadData);
const refreshSourceMock = vi.mocked(refreshSource);
const deleteSourceMock = vi.mocked(deleteSource);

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

const makeSource = (overrides: Partial<BlocklistSource> = {}): BlocklistSource => ({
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

const sourcesResponse = (sources: BlocklistSource[]): Response<BlocklistSource[]> => ({
  status: 200,
  data: sources,
  pagination: { page: 1, limit: 10, pages: 1, records: sources.length },
});

const mockProps = {
  t: (key: string) => key,
};

const renderPage = () => render(<InnerPage {...mockProps} />);

/**
 * antd renderiza toasts y `Modal.confirm` en portales fuera del árbol React y,
 * en jsdom, la animación de salida no termina: los nodos quedan en el DOM con
 * `pointer-events: none` y rompen el test siguiente. Los purgamos a mano.
 */
const resetAntdPortals = () => {
  message.destroy();
  Modal.destroyAll();
  document
    .querySelectorAll(
      ".ant-message, .ant-modal-root, .ant-modal-wrap, .ant-modal-mask",
    )
    .forEach((el) => el.remove());
};

const rowCount = (): number =>
  document.querySelectorAll(".ant-table-tbody tr.ant-table-row").length;

describe("BlocklistsPage", () => {
  let messageWarningSpy: ReturnType<typeof vi.spyOn>;
  let messageErrorSpy: ReturnType<typeof vi.spyOn>;
  let messageSuccessSpy: ReturnType<typeof vi.spyOn>;

  beforeEach(() => {
    loadDataMock.mockReset();
    refreshSourceMock.mockReset();
    deleteSourceMock.mockReset();
    resetAntdPortals();

    // Spy on antd message methods so we can assert on them without DOM dependency
    messageWarningSpy = vi.spyOn(message, "warning");
    messageErrorSpy = vi.spyOn(message, "error");
    messageSuccessSpy = vi.spyOn(message, "success");
  });

  afterEach(async () => {
    resetAntdPortals();
    cleanup();
    await new Promise((resolve) => setTimeout(resolve, 0));
    vi.restoreAllMocks();
  });

  it("renderiza la tabla con los fuentes", async () => {
    const sources = [
      makeSource({ id: 1, name: "firehol", status: "healthy" }),
      makeSource({
        id: 2,
        name: "spamhaus",
        mode: "log_only",
        status: "failed",
        last_error: "timeout",
        entry_count: 42,
      }),
    ];
    loadDataMock.mockResolvedValue(sourcesResponse(sources));

    renderPage();

    await waitFor(() => expect(rowCount()).toBe(2));

    expect(document.body.textContent).toContain("firehol");
    expect(document.body.textContent).toContain("spamhaus");
  });

  it("muestra el mode badge con color correcto", async () => {
    loadDataMock.mockResolvedValue(
      sourcesResponse([
        makeSource({ id: 1, mode: "enforce" }),
        makeSource({ id: 2, name: "sp", mode: "log_only" }),
      ]),
    );

    renderPage();

    await waitFor(() => expect(rowCount()).toBe(2));

    const tags = document.querySelectorAll(".ant-tag");
    const tagTexts = Array.from(tags).map((el) => el.textContent);
    expect(tagTexts).toContain("Enforce");
    expect(tagTexts).toContain("Log Only");
  });

  it("muestra status badge healthy y failed", async () => {
    loadDataMock.mockResolvedValue(
      sourcesResponse([
        makeSource({ id: 1, status: "healthy" }),
        makeSource({ id: 2, name: "sp", status: "failed", last_error: "err" }),
      ]),
    );

    renderPage();

    await waitFor(() => expect(rowCount()).toBe(2));

    const tags = document.querySelectorAll(".ant-tag");
    const tagTexts = Array.from(tags).map((el) => el.textContent);
    expect(tagTexts).toContain("Healthy");
    expect(tagTexts).toContain("Failed");
  });

  it("renderiza empty state cuando no hay fuentes", async () => {
    loadDataMock.mockResolvedValue(sourcesResponse([]));

    renderPage();

    await waitFor(() => {
      const empty = document.querySelector(".ant-empty");
      expect(empty).toBeInTheDocument();
    });
  });

  it("llama refreshSource al pulsar el botón de refresh", async () => {
    const source = makeSource({ id: 5, name: "test" });
    loadDataMock.mockResolvedValue(sourcesResponse([source]));
    refreshSourceMock.mockResolvedValue({ status: 200, data: source });

    renderPage();
    await waitFor(() => expect(rowCount()).toBe(1));

    const refreshBtn = document.querySelector("[title='Refresh']");
    expect(refreshBtn).toBeInTheDocument();

    // Ensure the click happens after the button is rendered and stable
    await userEvent.click(refreshBtn!);

    // The handler is async; wait for the API call to be registered
    await waitFor(() => expect(refreshSourceMock).toHaveBeenCalledWith(5), {
      timeout: 2000,
    });
  });

  it("llama deleteSource al confirmar el borrado", async () => {
    const source = makeSource({ id: 7, name: "old" });
    loadDataMock.mockResolvedValue(sourcesResponse([source]));
    deleteSourceMock.mockResolvedValue({ status: 200, message: "Deleted" });

    renderPage();
    await waitFor(() => expect(rowCount()).toBe(1));

    const deleteBtn = document.querySelector("[title='Delete']");
    expect(deleteBtn).toBeInTheDocument();

    await userEvent.click(deleteBtn!);

    // Wait for the Modal.confirm portal to render the OK button
    const okBtn = await waitFor(
      () => {
        const btn = document.querySelector(
          ".ant-modal-confirm-btns .ant-btn-primary",
        );
        if (!btn) throw new Error("OK button not found in modal");
        return btn as HTMLElement;
      },
      { timeout: 2000 },
    );

    await userEvent.click(okBtn);

    await waitFor(
      () => expect(deleteSourceMock).toHaveBeenCalledWith(7),
      { timeout: 2000 },
    );
  });

  it("no reporta 'Refresh triggered' y avisa cuando el refresh falla (200 con status failed)", async () => {
    const source = makeSource({ id: 9, name: "broken" });
    loadDataMock.mockResolvedValue(sourcesResponse([source]));
    refreshSourceMock.mockResolvedValue({
      status: 200,
      data: makeSource({
        id: 9,
        name: "broken",
        status: "failed",
        last_error: "connection timeout",
      }),
    });

    renderPage();
    await waitFor(() => expect(rowCount()).toBe(1));

    const refreshBtn = document.querySelector("[title='Refresh']");
    expect(refreshBtn).toBeInTheDocument();
    await userEvent.click(refreshBtn!);

    // Assert on the mocked message methods instead of DOM text
    await waitFor(() => {
      expect(messageWarningSpy).toHaveBeenCalledWith("connection timeout");
    });

    // Ensure no success message was called
    expect(messageSuccessSpy).not.toHaveBeenCalledWith("Refresh triggered");
  });

  it("muestra error cuando el borrado falla", async () => {
    const source = makeSource({ id: 8, name: "keep" });
    loadDataMock.mockResolvedValue(sourcesResponse([source]));
    deleteSourceMock.mockResolvedValue({
      status: 500,
      message: "Server exploded",
    });

    renderPage();
    await waitFor(() => expect(rowCount()).toBe(1));

    await userEvent.click(document.querySelector("[title='Delete']")!);

    const okBtn = await waitFor(
      () => {
        const btn = document.querySelector(
          ".ant-modal-confirm-btns .ant-btn-primary",
        );
        if (!btn) throw new Error("OK button not found");
        return btn as HTMLElement;
      },
      { timeout: 2000 },
    );
    await userEvent.click(okBtn);

    // Assert on the mocked message.error method
    await waitFor(() => {
      expect(messageErrorSpy).toHaveBeenCalledWith("Server exploded");
    });
  });

  it("muestra error si deleteSource lanza una excepción", async () => {
    const source = makeSource({ id: 11, name: "boom" });
    loadDataMock.mockResolvedValue(sourcesResponse([source]));
    deleteSourceMock.mockRejectedValue(new Error("network down"));

    renderPage();
    await waitFor(() => expect(rowCount()).toBe(1));

    await userEvent.click(document.querySelector("[title='Delete']")!);

    const okBtn = await waitFor(
      () => {
        const btn = document.querySelector(
          ".ant-modal-confirm-btns .ant-btn-primary",
        );
        if (!btn) throw new Error("OK button not found");
        return btn as HTMLElement;
      },
      { timeout: 2000 },
    );
    await userEvent.click(okBtn);

    // Assert on the mocked message.error method
    await waitFor(() => {
      expect(messageErrorSpy).toHaveBeenCalledWith("network down");
    });
  });

  it("expone aria-label en los botones icon-only", async () => {
    loadDataMock.mockResolvedValue(sourcesResponse([makeSource({ id: 1 })]));

    renderPage();
    await waitFor(() => expect(rowCount()).toBe(1));

    expect(document.querySelector("[aria-label='Refresh']")).toBeInTheDocument();
    expect(document.querySelector("[aria-label='Edit']")).toBeInTheDocument();
    expect(document.querySelector("[aria-label='Delete']")).toBeInTheDocument();
    expect(
      document.querySelector("[aria-label='Add Source']"),
    ).toBeInTheDocument();
  });
});