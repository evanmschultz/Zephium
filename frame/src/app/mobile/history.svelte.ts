import type { HistoryEntry, Transport } from "./ipc";
import { clearRange, type ClearSpan } from "./model/format";

const PAGE = 60;
const SEARCH_LIMIT = 100;

/**
 * The history sheet's list: pages of visits newest first, or the matches
 * for a search. A reply that arrives after a newer request is dropped, so
 * fast typing never shows an older query's rows.
 */
export class HistoryModel {
  entries = $state<HistoryEntry[]>([]);
  query = $state("");
  loading = $state(false);
  done = $state(false);
  failed = $state(false);

  readonly #transport: Transport;
  #generation = 0;

  constructor(transport: Transport) {
    this.#transport = transport;
  }

  /** Starts over from the newest visit, or from a new search. */
  async reload(query = this.query): Promise<void> {
    this.query = query;
    const generation = ++this.#generation;
    this.loading = true;
    this.failed = false;
    try {
      const text = query.trim();
      const entries = text
        ? await this.#transport.invoke("history_search", { query: text, limit: SEARCH_LIMIT })
        : await this.#transport.invoke("history_page", { before: null, limit: PAGE });
      if (generation !== this.#generation) return;
      this.entries = entries;
      this.done = text ? true : entries.length < PAGE;
    } catch {
      if (generation === this.#generation) this.failed = true;
    } finally {
      if (generation === this.#generation) this.loading = false;
    }
  }

  /** The next page of visits; searches come whole. */
  async more(): Promise<void> {
    if (this.loading || this.done || this.query.trim()) return;
    const before = this.entries.at(-1)?.id ?? null;
    const generation = ++this.#generation;
    this.loading = true;
    try {
      const page = await this.#transport.invoke("history_page", { before, limit: PAGE });
      if (generation !== this.#generation) return;
      // Pages run down the ids; a row at or above the cursor is one already shown.
      const fresh = before === null ? page : page.filter((entry) => entry.id < before);
      this.entries = [...this.entries, ...fresh];
      this.done = page.length < PAGE;
    } catch {
      if (generation === this.#generation) this.failed = true;
    } finally {
      if (generation === this.#generation) this.loading = false;
    }
  }

  /** Forgets every visit to the page; the list drops it once native has. */
  async forget(url: string): Promise<boolean> {
    try {
      await this.#transport.invoke("history_forget", { urls: [url] });
    } catch {
      return false;
    }
    this.entries = this.entries.filter((entry) => entry.url !== url);
    return true;
  }

  async clear(span: ClearSpan, now = Math.floor(Date.now() / 1000)): Promise<boolean> {
    try {
      await this.#transport.invoke("history_clear", clearRange(span, now));
    } catch {
      return false;
    }
    await this.reload();
    return true;
  }
}
