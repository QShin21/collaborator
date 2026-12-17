import type { ReviewDetailData, RoundSummary } from "../types";

interface CachedReviewDetail {
  data: ReviewDetailData;
  status: string;
  summary: string;
  finishedMs: number | null;
}

/**
 * Manages the review list, pagination across incoming snapshots, out-of-list deep-links,
 * and detail cache invalidation (Rework #8, #10, #11, #15).
 */
export class ReviewStore {
  private lastCount = 0;
  private lastSnapshotItems: RoundSummary[] = [];
  private extraItems: RoundSummary[] = [];
  private extraMore: boolean | null = null;
  private tempTopRound: RoundSummary | null = null;
  private pendingTempRoundId: number | null = null;
  private pendingScrollRoundId: number | null = null;

  private readonly openIds = new Set<number>();
  private readonly detailCache = new Map<number, CachedReviewDetail>();
  private readonly loadingIds = new Set<number>();
  private readonly errors = new Map<number, string>();
  private readonly openSubdetails = new Set<string>();

  getOpenSubdetails(): Set<string> {
    return this.openSubdetails;
  }

  isOpen(roundId: number): boolean {
    return this.openIds.has(roundId);
  }

  isLoading(roundId: number): boolean {
    return this.loadingIds.has(roundId);
  }

  getError(roundId: number): string | null {
    return this.errors.get(roundId) ?? null;
  }

  getDetail(roundId: number): ReviewDetailData | undefined {
    return this.detailCache.get(roundId)?.data;
  }

  getPendingScrollRoundId(): number | null {
    return this.pendingScrollRoundId;
  }

  setPendingScrollRoundId(roundId: number | null): void {
    this.pendingScrollRoundId = roundId;
  }

  clearPendingScrollRoundId(): void {
    this.pendingScrollRoundId = null;
  }

  clearAll(): void {
    this.lastCount = 0;
    this.lastSnapshotItems = [];
    this.extraItems = [];
    this.extraMore = null;
    this.tempTopRound = null;
    this.pendingTempRoundId = null;
    this.pendingScrollRoundId = null;
    this.openIds.clear();
    this.detailCache.clear();
    this.loadingIds.clear();
    this.errors.clear();
    this.openSubdetails.clear();
  }

  /**
   * Syncs with an incoming snapshot's review list.
   * Returns round IDs that are currently expanded and need an immediate re-fetch (#8).
   */
  syncWithSnapshot(reviewsCount: number, snapshotItems: RoundSummary[]): number[] {
    // Rework #10: unconditionally clear everything when count is 0.
    if (reviewsCount === 0) {
      this.clearAll();
      return [];
    }

    // If count dropped below previous count (e.g. clear_data followed by a new review), reset history.
    if (this.lastCount > 0 && reviewsCount < this.lastCount) {
      this.extraItems = [];
      this.extraMore = null;
      this.tempTopRound = null;
      this.pendingTempRoundId = null;
      this.detailCache.clear();
      this.errors.clear();
    } else if (this.extraItems.length > 0 && this.lastSnapshotItems.length > 0 && snapshotItems.length > 0) {
      // Rework #15: preserve items pushed out of the top-20 snapshot window into extraItems so no middle item vanishes.
      const nextIds = new Set(snapshotItems.map((r) => r.id));
      const minSnapshotId = snapshotItems.reduce((min, r) => (r.id < min ? r.id : min), snapshotItems[0].id);
      const pushedOut = this.lastSnapshotItems.filter((r) => !nextIds.has(r.id) && r.id < minSnapshotId);
      if (pushedOut.length > 0) {
        const merged = new Map<number, RoundSummary>();
        for (const item of [...pushedOut, ...this.extraItems]) {
          if (!nextIds.has(item.id) && !merged.has(item.id)) {
            merged.set(item.id, item);
          }
        }
        this.extraItems = [...merged.values()].sort((a, b) => b.id - a.id);
      } else {
        this.extraItems = this.extraItems.filter((r) => !nextIds.has(r.id));
      }
    }

    // If tempTopRound now appears in the regular list, drop the temporary slot.
    if (this.tempTopRound && snapshotItems.some((r) => r.id === this.tempTopRound!.id)) {
      this.tempTopRound = null;
    }
    if (this.pendingTempRoundId !== null && snapshotItems.some((r) => r.id === this.pendingTempRoundId)) {
      this.pendingTempRoundId = null;
    }

    this.lastCount = reviewsCount;
    this.lastSnapshotItems = snapshotItems;

    // Rework #8: invalidate cached detail whenever status, summary, or finished_ms changed.
    const toRefetch: number[] = [];
    for (const row of snapshotItems) {
      const cached = this.detailCache.get(row.id);
      const rowStatus = row.status ?? "";
      const rowSummary = row.summary ?? "";
      const rowFinished = typeof row.finished_ms === "number" ? row.finished_ms : null;

      if (cached) {
        const changed =
          cached.status !== rowStatus ||
          cached.summary !== rowSummary ||
          cached.finishedMs !== rowFinished ||
          rowStatus === "running";
        if (changed) {
          this.detailCache.delete(row.id);
          if (this.openIds.has(row.id) && !this.loadingIds.has(row.id)) {
            toRefetch.push(row.id);
          }
        }
      } else if (this.openIds.has(row.id) && rowStatus === "running" && !this.loadingIds.has(row.id)) {
        toRefetch.push(row.id);
      }
    }

    // Also re-fetch open running rounds not currently in snapshotItems (e.g. tempTopRound).
    for (const openId of this.openIds) {
      if (toRefetch.includes(openId) || this.loadingIds.has(openId)) continue;
      const cached = this.detailCache.get(openId);
      if (cached && cached.status === "running") {
        this.detailCache.delete(openId);
        toRefetch.push(openId);
      }
    }

    return toRefetch;
  }

  hasInRegularList(roundId: number, snapshotItems: RoundSummary[]): boolean {
    return snapshotItems.some((r) => r.id === roundId) || this.extraItems.some((r) => r.id === roundId);
  }

  openRow(roundId: number, inCurrentList: boolean): boolean {
    this.openIds.add(roundId);
    if (!inCurrentList) {
      if (this.tempTopRound && this.tempTopRound.id !== roundId) {
        this.tempTopRound = null;
      }
      this.pendingTempRoundId = roundId;
      this.pendingScrollRoundId = roundId;
    }
    const cached = this.detailCache.get(roundId);
    return !cached || cached.status === "running";
  }

  closeRow(roundId: number): void {
    this.openIds.delete(roundId);
    if (this.detailCache.get(roundId)?.status === "running") {
      this.detailCache.delete(roundId);
    }
    if (this.pendingTempRoundId === roundId && !this.tempTopRound) {
      this.pendingTempRoundId = null;
      this.errors.delete(roundId);
    }
  }

  beginFetch(roundId: number): void {
    this.loadingIds.add(roundId);
    this.errors.delete(roundId);
  }

  finishFetchSuccess(roundId: number, data: ReviewDetailData, inRegularList: boolean): void {
    this.loadingIds.delete(roundId);
    this.errors.delete(roundId);
    const round = data.round;
    const status = round?.status ?? "";
    const summary = round?.summary ?? "";
    const finishedMs = typeof round?.finished_ms === "number" ? round.finished_ms : null;

    if (this.openIds.has(roundId) || status !== "running") {
      this.detailCache.set(roundId, { data, status, summary, finishedMs });
    }
    if (!inRegularList && round) {
      this.tempTopRound = round;
      this.pendingTempRoundId = null;
    } else if (this.pendingTempRoundId === roundId) {
      this.pendingTempRoundId = null;
    }
  }

  finishFetchError(roundId: number, message: string): void {
    this.loadingIds.delete(roundId);
    this.errors.set(roundId, message);
  }

  appendOlderPage(items: RoundSummary[], more: boolean): void {
    const existing = new Set<number>([
      ...this.lastSnapshotItems.map((r) => r.id),
      ...this.extraItems.map((r) => r.id),
    ]);
    const added = items.filter((r) => !existing.has(r.id));
    this.extraItems = [...this.extraItems, ...added].sort((a, b) => b.id - a.id);
    this.extraMore = more;
  }

  /**
   * Produces the ordered list of rows to display, including any out-of-list deep-linked
   * record (or its loading/error placeholder) at the top (#11, #15).
   */
  getDisplayRounds(snapshotItems: RoundSummary[]): {
    rows: RoundSummary[];
    placeholderRoundId: number | null;
    hasMore: boolean;
    lastStoreId: number | null;
  } {
    const rows: RoundSummary[] = [];
    const seen = new Set<number>();

    const inStore = (id: number): boolean =>
      snapshotItems.some((r) => r.id === id) || this.extraItems.some((r) => r.id === id);

    let placeholderRoundId: number | null = null;
    if (this.tempTopRound && !inStore(this.tempTopRound.id)) {
      rows.push(this.tempTopRound);
      seen.add(this.tempTopRound.id);
    } else if (this.pendingTempRoundId !== null && !inStore(this.pendingTempRoundId)) {
      placeholderRoundId = this.pendingTempRoundId;
    }

    for (const item of snapshotItems) {
      if (!seen.has(item.id)) {
        rows.push(item);
        seen.add(item.id);
      }
    }
    for (const item of this.extraItems) {
      if (!seen.has(item.id)) {
        rows.push(item);
        seen.add(item.id);
      }
    }

    const storeRowsCount = snapshotItems.length + this.extraItems.filter((e) => !snapshotItems.some((s) => s.id === e.id)).length;
    const hasMore = this.extraMore !== null ? this.extraMore : this.lastCount > storeRowsCount;
    const lastStoreItem =
      this.extraItems.length > 0
        ? this.extraItems[this.extraItems.length - 1]
        : snapshotItems.length > 0
          ? snapshotItems[snapshotItems.length - 1]
          : null;

    return {
      rows,
      placeholderRoundId,
      hasMore,
      lastStoreId: lastStoreItem ? lastStoreItem.id : null,
    };
  }
}
