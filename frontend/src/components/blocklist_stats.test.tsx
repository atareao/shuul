import { describe, it, expect, vi, beforeAll, beforeEach, afterEach } from "vitest";
import { render, waitFor, cleanup } from "@testing-library/react";
import { InnerBlocklistStats } from "./blocklist_stats";
import type { BlocklistStats } from "@/models/blocklist_source";
import type Response from "@/models/response";

vi.mock("@/common/utils", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/common/utils")>();
  return { ...actual, loadData: vi.fn() };
});

vi.mock("@/constants", () => ({
  BASE_URL: "http://localhost:3000",
}));

import { loadData } from "@/common/utils";
const loadDataMock = vi.mocked(loadData);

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

const statsResponse = (stats: BlocklistStats): Response<BlocklistStats> => ({
  status: 200,
  data: stats,
});

describe("BlocklistStats", () => {
  beforeEach(() => {
    loadDataMock.mockReset();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("muestra los métricas con datos mock", async () => {
    const stats: BlocklistStats = {
      hits_enforce_total: 12,
      hits_log_only_total: 5,
      top_sources: [
        { id: 1, name: "firehol", count: 10 },
        { id: 2, name: "spamhaus", count: 3 },
      ],
    };
    loadDataMock.mockResolvedValue(statsResponse(stats));

    render(<InnerBlocklistStats />);

    await waitFor(() => {
      expect(document.body.textContent).toContain("12");
      expect(document.body.textContent).toContain("5");
      expect(document.body.textContent).toContain("firehol");
      expect(document.body.textContent).toContain("spamhaus");
    });
  });

  it("muestra el spin de carga mientras carga los datos", async () => {
    // Retardamos la proma para que se observe el estado de carga.
    loadDataMock.mockReturnValue(new Promise(() => {}));

    render(<InnerBlocklistStats />);

    // El spin aparece mientras carga.
    expect(document.querySelector(".ant-spin")).toBeInTheDocument();
  });

  it("muestra el estado de error cuando la API falla", async () => {
    loadDataMock.mockResolvedValue({ status: 500, message: "Internal error" });

    render(<InnerBlocklistStats />);

    await waitFor(() => {
      expect(document.body.textContent).toContain(
        "Failed to load blocklist stats",
      );
    });
  });

  it("no muestra la sección Top Sources cuando la lista queda vacía", async () => {
    const stats: BlocklistStats = {
      hits_enforce_total: 0,
      hits_log_only_total: 0,
      top_sources: [],
    };
    loadDataMock.mockResolvedValue(statsResponse(stats));

    render(<InnerBlocklistStats />);

    await waitFor(() => {
      expect(document.body.textContent).toContain("Blocklist Enforce Hits");
    });

    expect(document.body.textContent).not.toContain("Top Sources");
  });
});