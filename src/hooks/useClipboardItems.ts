import { useCallback, useEffect, useRef, useState } from "react";
import type { ClipboardItem, ClipboardItemQuery } from "@/types/clipboard";
import {
  CLIPBOARD_CACHE_MAX_ROWS,
  CLIPBOARD_PAGE_SIZE,
  CLIPBOARD_PRELOAD_ROWS,
  type ClipboardItemsRange,
  getMissingClipboardRanges,
  isClipboardRangeLoaded,
  normalizeClipboardFetchRange,
} from "./clipboardItemRanges";
import {
  fetchClipboardPageWithTiming,
  findClipboardItemInMap,
  getClipboardItemIndexInMap,
  mergeClipboardFetchedPage,
  patchClipboardItemByIdInMap,
  patchClipboardSourceAppInMap,
  removeClipboardItemFromMap,
  serializeClipboardQuery,
  upsertClipboardItemCache,
} from "./clipboardItemUpdates";

interface FetchRangeOptions {
  force?: boolean;
  replace?: boolean;
  token: number;
}

/**
 * 剪贴板列表 range cache：Rust 仍是查询、排序、搜索和 payload 裁剪的唯一真相；
 * 前端只按 Virtuoso 的可视范围缓存少量已加载行，避免无限滚动后持有完整列表。
 */
export const useClipboardItems = (
  query: ClipboardItemQuery,
  trackStartup = true,
) => {
  const queryKey = serializeClipboardQuery(query);
  const queryRef = useRef(query);
  const queryKeyRef = useRef(queryKey);
  queryKeyRef.current = queryKey;
  const trackStartupRef = useRef(trackStartup);
  trackStartupRef.current = trackStartup;

  const requestTokenRef = useRef(0);
  const staleRangeRef = useRef(false);
  const itemsRef = useRef(new Map<number, ClipboardItem>());
  const totalRef = useRef(0);
  const loadingRangesRef = useRef<ClipboardItemsRange[]>([]);
  const loadedInitialRef = useRef(false);
  const viewRangeRef = useRef<ClipboardItemsRange>({
    end: CLIPBOARD_PAGE_SIZE - 1,
    start: 0,
  });

  const [items, setItems] = useState(() => new Map<number, ClipboardItem>());
  const [total, setTotal] = useState(0);
  const [loading, setLoading] = useState(true);
  const [loadedInitial, setLoadedInitial] = useState(false);
  const [committedQueryKey, setCommittedQueryKey] = useState("");
  const [loadingRangeCount, setLoadingRangeCount] = useState(0);

  const commitItems = useCallback((nextItems: Map<number, ClipboardItem>) => {
    itemsRef.current = nextItems;
    setItems(nextItems);
  }, []);

  const commitTotal = useCallback((nextTotal: number) => {
    totalRef.current = nextTotal;
    setTotal(nextTotal);
  }, []);

  const commitLoadedInitial = useCallback((nextLoadedInitial: boolean) => {
    loadedInitialRef.current = nextLoadedInitial;
    setLoadedInitial(nextLoadedInitial);
  }, []);

  const resetLoadingRanges = useCallback(() => {
    loadingRangesRef.current = [];
    setLoadingRangeCount(0);
  }, []);

  const addLoadingRange = useCallback((range: ClipboardItemsRange) => {
    loadingRangesRef.current = [...loadingRangesRef.current, range];
    setLoadingRangeCount(loadingRangesRef.current.length);
  }, []);

  const removeLoadingRange = useCallback((range: ClipboardItemsRange) => {
    loadingRangesRef.current = loadingRangesRef.current.filter((current) => {
      return current !== range;
    });
    setLoadingRangeCount(loadingRangesRef.current.length);
  }, []);

  const fetchRange = useCallback(
    async function fetchRange(
      rawStartIndex: number,
      rawEndIndex: number,
      options: FetchRangeOptions,
    ): Promise<void> {
      if (options.token !== requestTokenRef.current) return;

      const range = normalizeClipboardFetchRange(
        rawStartIndex,
        rawEndIndex,
        totalRef.current,
      );
      if (range === null) return;

      let ranges = options.force
        ? [range]
        : getMissingClipboardRanges(
            itemsRef.current,
            loadingRangesRef.current,
            range,
          );
      if (ranges.length === 0) return;

      if (staleRangeRef.current) {
        // 暂缓刷新时保留已显示行；需要补读时整段换代，不能把旧位置与新分页拼接。
        staleRangeRef.current = false;
        itemsRef.current = new Map();
        ranges = [range];
      }

      const requestQueryKey = queryKeyRef.current;

      await Promise.all(
        ranges.map(async (range) => {
          addLoadingRange(range);

          try {
            const page = await fetchClipboardPageWithTiming({
              query: queryRef.current,
              range,
              trackStartup: trackStartupRef.current,
            });
            if (options.token !== requestTokenRef.current) return;

            const merged = mergeClipboardFetchedPage({
              currentItems: itemsRef.current,
              pageList: page.list,
              pageTotal: page.total,
              range,
              replace: options.replace,
              viewRange: viewRangeRef.current,
            });
            commitItems(merged.items);
            commitTotal(merged.total);
            setCommittedQueryKey(requestQueryKey);
            commitLoadedInitial(true);
          } catch {
            // 命令包装层已统一 log + toast；这里只避免初始请求失败后卡在 loading。
            if (
              options.token === requestTokenRef.current &&
              !loadedInitialRef.current
            ) {
              commitItems(new Map());
              commitTotal(0);
              setCommittedQueryKey(requestQueryKey);
              commitLoadedInitial(true);
            }
          } finally {
            if (options.token === requestTokenRef.current) {
              removeLoadingRange(range);
              setLoading(false);
            } else if (
              staleRangeRef.current &&
              !isClipboardRangeLoaded(itemsRef.current, viewRangeRef.current)
            ) {
              // 数据变化取消了正在补读的可见行时，补完该次滚动，避免占位行一直无法加载。
              void fetchRange(
                viewRangeRef.current.start - CLIPBOARD_PRELOAD_ROWS,
                viewRangeRef.current.end + CLIPBOARD_PRELOAD_ROWS,
                { token: requestTokenRef.current },
              );
            }
          }
        }),
      );
    },
    [
      addLoadingRange,
      commitItems,
      commitLoadedInitial,
      commitTotal,
      removeLoadingRange,
    ],
  );

  /** 标记排序位置可能已变化，但不主动刷新正在浏览的已加载行。 */
  const invalidate = useCallback(() => {
    requestTokenRef.current += 1;
    staleRangeRef.current = true;
    resetLoadingRanges();
  }, [resetLoadingRanges]);

  const restartFromTop = useCallback(
    (clearCommitted: boolean) => {
      if (!clearCommitted) itemsRef.current = new Map();
      const token = requestTokenRef.current + 1;
      requestTokenRef.current = token;
      staleRangeRef.current = false;
      resetLoadingRanges();

      if (clearCommitted || !loadedInitialRef.current) {
        commitItems(new Map());
        commitTotal(0);
        if (clearCommitted) setCommittedQueryKey("");
        commitLoadedInitial(false);
        setLoading(true);
      }

      viewRangeRef.current = {
        end: CLIPBOARD_PAGE_SIZE - 1,
        start: 0,
      };
      void fetchRange(0, CLIPBOARD_PAGE_SIZE - 1, { force: true, token });
    },
    [
      commitItems,
      commitLoadedInitial,
      commitTotal,
      fetchRange,
      resetLoadingRanges,
    ],
  );

  const reload = useCallback(() => {
    restartFromTop(false);
  }, [restartFromTop]);

  const resetAndReload = useCallback(() => {
    restartFromTop(true);
  }, [restartFromTop]);

  const reloadCurrentRange = useCallback(async () => {
    const token = requestTokenRef.current + 1;
    requestTokenRef.current = token;
    staleRangeRef.current = false;
    resetLoadingRanges();

    const { end, start } = viewRangeRef.current;
    await fetchRange(
      start - CLIPBOARD_PRELOAD_ROWS,
      end + CLIPBOARD_PRELOAD_ROWS,
      {
        force: true,
        replace: true,
        token,
      },
    );
  }, [fetchRange, resetLoadingRanges]);

  /**
   * 在已加载的顶部范围内增量插入或移动一条记录。只保留连续前缀缓存，
   * 让后续滚动按缺失范围重新读取，避免把旧分页位置与新排序混在一起。
   */
  const upsertItem = useCallback(
    (item: ClipboardItem, options: { existing: boolean }) => {
      if (staleRangeRef.current) {
        reload();
        return;
      }

      const next = upsertClipboardItemCache({
        existing: options.existing,
        item,
        items: itemsRef.current,
        maxItems: CLIPBOARD_CACHE_MAX_ROWS,
        query: queryRef.current,
        total: totalRef.current,
      });
      if (next === null) {
        reload();
        return;
      }

      requestTokenRef.current += 1;
      resetLoadingRanges();
      commitItems(next.items);
      commitTotal(next.total);
    },
    [commitItems, commitTotal, reload, resetLoadingRanges],
  );

  /** 使用一条权威记录携带的来源应用元数据，批量修补当前缓存中的同源卡片。 */
  const patchSourceApp = useCallback(
    (appId: string, source: ClipboardItem) => {
      const nextItems = patchClipboardSourceAppInMap(
        itemsRef.current,
        appId,
        source,
      );
      if (nextItems) commitItems(nextItems);
    },
    [commitItems],
  );

  const loadRange = useCallback(
    (startIndex: number, endIndex: number) => {
      viewRangeRef.current = {
        end: Math.max(startIndex, endIndex),
        start: Math.max(0, Math.min(startIndex, endIndex)),
      };

      void fetchRange(
        startIndex - CLIPBOARD_PRELOAD_ROWS,
        endIndex + CLIPBOARD_PRELOAD_ROWS,
        {
          token: requestTokenRef.current,
        },
      );
    },
    [fetchRange],
  );

  const getItem = useCallback(
    (index: number) => {
      return items.get(index) ?? null;
    },
    [items],
  );

  const findItemById = useCallback(
    (id: string) => {
      return findClipboardItemInMap(items, id);
    },
    [items],
  );

  const getItemIndexById = useCallback(
    (id: string) => {
      return getClipboardItemIndexInMap(items, id);
    },
    [items],
  );

  const removeItemById = useCallback(
    (id: string) => {
      const removeIndex = getItemIndexById(id);
      if (removeIndex === null) return;

      const token = requestTokenRef.current + 1;
      requestTokenRef.current = token;
      resetLoadingRanges();
      const wasStale = staleRangeRef.current;
      staleRangeRef.current = false;

      const next = removeClipboardItemFromMap({
        currentItems: itemsRef.current,
        id,
        removeIndex,
        total: totalRef.current,
        viewRange: viewRangeRef.current,
      });
      commitItems(next.items);
      commitTotal(next.total);
      if (wasStale) itemsRef.current = new Map();
      void fetchRange(
        viewRangeRef.current.start - CLIPBOARD_PRELOAD_ROWS,
        viewRangeRef.current.end + CLIPBOARD_PRELOAD_ROWS,
        {
          force: true,
          token,
        },
      );
    },
    [
      commitItems,
      commitTotal,
      fetchRange,
      getItemIndexById,
      resetLoadingRanges,
    ],
  );

  const patchItemById = useCallback(
    (id: string, patch: Partial<ClipboardItem>) => {
      const token = requestTokenRef.current + 1;
      requestTokenRef.current = token;
      resetLoadingRanges();
      const nextItems = patchClipboardItemByIdInMap(
        itemsRef.current,
        getItemIndexById(id),
        patch,
      );
      if (nextItems) commitItems(nextItems);

      void fetchRange(
        viewRangeRef.current.start - CLIPBOARD_PRELOAD_ROWS,
        viewRangeRef.current.end + CLIPBOARD_PRELOAD_ROWS,
        { token },
      );
    },
    [commitItems, fetchRange, getItemIndexById, resetLoadingRanges],
  );

  useEffect(() => {
    queryRef.current = {
      favorite: query.favorite,
      group: query.group,
      groupId: query.groupId,
      keyword: query.keyword,
      kind: query.kind,
      pinned: query.pinned,
      sort: query.sort,
    };
    resetAndReload();

    return () => {
      requestTokenRef.current += 1;
      staleRangeRef.current = false;
      loadingRangesRef.current = [];
    };
  }, [
    resetAndReload,
    query.favorite,
    query.group,
    query.groupId,
    query.keyword,
    query.kind,
    query.pinned,
    query.sort,
  ]);

  return {
    findItemById,
    getItem,
    getItemIndexById,
    invalidate,
    loadedInitial,
    loadedItems: items,
    loading,
    loadingMore: loadingRangeCount > 0 && loadedInitial,
    loadRange,
    patchItemById,
    patchSourceApp,
    queryReady: loadedInitial && committedQueryKey === queryKey,
    reload,
    reloadCurrentRange,
    removeItemById,
    total,
    upsertItem,
  };
};
