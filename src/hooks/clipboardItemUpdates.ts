import { listClipboardItems } from "@/commands";
import type {
  ClipboardItem,
  ClipboardItemQuery,
  ClipboardItemSort,
} from "@/types/clipboard";
import { recordStartupTiming } from "@/utils/startupTiming";
import {
  type ClipboardItemsRange,
  trimClipboardItemsCache,
} from "./clipboardItemRanges";

/** 拉取单个范围分页并在需要时记录启动阶段耗时。 */
export async function fetchClipboardPageWithTiming(input: {
  query: ClipboardItemQuery;
  range: ClipboardItemsRange;
  trackStartup: boolean;
}) {
  const requestStartedAt = performance.now();
  try {
    if (input.trackStartup) {
      recordStartupTiming("clipboard-request", { offset: input.range.start });
    }
    const page = await listClipboardItems({
      ...input.query,
      limit: input.range.end - input.range.start + 1,
      offset: input.range.start,
    });
    if (input.trackStartup) {
      recordStartupTiming("clipboard-response", {
        requestMs: Math.round(performance.now() - requestStartedAt),
        rows: page.list.length,
        total: page.total,
      });
    }
    return page;
  } catch (error) {
    if (input.trackStartup) {
      recordStartupTiming("clipboard-request-failed", {
        requestMs: Math.round(performance.now() - requestStartedAt),
      });
    }
    throw error;
  }
}

interface UpsertClipboardItemCacheInput {
  existing: boolean;
  item: ClipboardItem;
  items: Map<number, ClipboardItem>;
  maxItems: number;
  query: ClipboardItemQuery;
  total: number;
}

interface UpsertClipboardItemCacheResult {
  items: Map<number, ClipboardItem>;
  total: number;
}

/** 序列化剪贴板查询条件，用于追踪已提交的列表状态。 */
export function serializeClipboardQuery(query: ClipboardItemQuery) {
  return [
    query.favorite ? "1" : "0",
    query.groupId ?? "",
    query.keyword ?? "",
    query.kind ?? "",
    query.pinned ? "1" : "0",
    query.sort ?? "",
  ].join("\0");
}

/** 将分页拉取结果合并进缓存并按当前可视范围裁剪。 */
export function mergeClipboardFetchedPage(input: {
  currentItems: Map<number, ClipboardItem>;
  pageList: ClipboardItem[];
  pageTotal: number;
  range: ClipboardItemsRange;
  replace?: boolean;
  viewRange: ClipboardItemsRange;
}): UpsertClipboardItemCacheResult {
  const nextTotal = Math.max(0, input.pageTotal);
  const nextItems = input.replace
    ? new Map<number, ClipboardItem>()
    : new Map(input.currentItems);

  input.pageList.forEach((item, offset) => {
    const index = input.range.start + offset;
    if (index < nextTotal) nextItems.set(index, item);
  });

  trimClipboardItemsCache(nextItems, input.viewRange, nextTotal);

  return {
    items: nextItems,
    total: nextTotal,
  };
}

/** 批量修补缓存中同来源应用的图标和主题元数据。 */
export function patchClipboardSourceAppInMap(
  currentItems: Map<number, ClipboardItem>,
  appId: string,
  source: ClipboardItem,
): Map<number, ClipboardItem> | null {
  let changed = false;
  const nextItems = new Map(currentItems);

  for (const [index, item] of nextItems) {
    if (item.sourceAppId !== appId) continue;

    nextItems.set(index, {
      ...item,
      sourceAppAccentEnd: source.sourceAppAccentEnd,
      sourceAppAccentStart: source.sourceAppAccentStart,
      sourceAppIconFile: source.sourceAppIconFile,
      sourceAppIconPath: source.sourceAppIconPath,
      sourceAppName: source.sourceAppName,
    });
    changed = true;
  }

  return changed ? nextItems : null;
}

/** 按记录 ID 局部更新缓存中的单条剪贴板记录。 */
export function patchClipboardItemByIdInMap(
  currentItems: Map<number, ClipboardItem>,
  index: number | null,
  patch: Partial<ClipboardItem>,
): Map<number, ClipboardItem> | null {
  const current = index === null ? null : currentItems.get(index);
  if (index === null || !current) return null;

  const nextItems = new Map(currentItems);
  nextItems.set(index, { ...current, ...patch });
  return nextItems;
}

/** 在缓存映射中按 ID 查找剪贴板记录。 */
export function findClipboardItemInMap(
  items: Map<number, ClipboardItem>,
  id: string,
) {
  for (const item of items.values()) {
    if (item.id === id) return item;
  }

  return null;
}

/** 在缓存映射中按 ID 查找剪贴板记录索引。 */
export function getClipboardItemIndexInMap(
  items: Map<number, ClipboardItem>,
  id: string,
) {
  for (const [index, item] of items) {
    if (item.id === id) return index;
  }

  return null;
}

/** 从缓存映射中移除指定记录，并将后续索引前移。 */
export function removeClipboardItemFromMap(input: {
  currentItems: Map<number, ClipboardItem>;
  id: string;
  removeIndex: number;
  total: number;
  viewRange: ClipboardItemsRange;
}): UpsertClipboardItemCacheResult {
  const nextItems = new Map<number, ClipboardItem>();
  for (const [index, item] of input.currentItems) {
    if (item.id === input.id) continue;

    nextItems.set(index > input.removeIndex ? index - 1 : index, item);
  }

  const nextTotal = Math.max(0, input.total - 1);
  trimClipboardItemsCache(nextItems, input.viewRange, nextTotal);

  return {
    items: nextItems,
    total: nextTotal,
  };
}

/**
 * 在已加载的连续顶部缓存中插入或移动一条权威记录。
 * 调用方只在无关键词查询时使用；位置超出已知排序边界时返回 null，由 Rust 重读分页。
 */
export function upsertClipboardItemCache(
  input: UpsertClipboardItemCacheInput,
): UpsertClipboardItemCacheResult | null {
  const prefix = getLoadedPrefix(input.items);
  const loadedExisting = prefix.some((current) => {
    return current.id === input.item.id;
  });
  const matches = itemMatchesQuery(input.item, input.query);
  const boundary = prefix[prefix.length - 1];
  if (
    matches &&
    prefix.length < input.total &&
    (!boundary ||
      compareClipboardItems(input.item, boundary, input.query.sort) > 0)
  ) {
    return null;
  }

  let total = input.total;
  if (!input.existing && !loadedExisting && matches) total += 1;
  if (loadedExisting && !matches) total = Math.max(0, total - 1);

  const nextPrefix = prefix.filter((current) => {
    return current.id !== input.item.id;
  });
  if (matches) nextPrefix.push(input.item);
  nextPrefix.sort((left, right) => {
    return compareClipboardItems(left, right, input.query.sort);
  });

  const inserted = !input.existing && !loadedExisting && matches;
  const targetSize = Math.min(
    total,
    input.maxItems,
    Math.max(prefix.length + (inserted ? 1 : 0), matches ? 1 : 0),
  );
  const items = new Map<number, ClipboardItem>();
  nextPrefix.slice(0, targetSize).forEach((current, index) => {
    items.set(index, current);
  });

  return { items, total };
}

function getLoadedPrefix(items: Map<number, ClipboardItem>) {
  const prefix: ClipboardItem[] = [];
  for (let index = 0; ; index += 1) {
    const item = items.get(index);
    if (!item) return prefix;
    prefix.push(item);
  }
}

function itemMatchesQuery(item: ClipboardItem, query: ClipboardItemQuery) {
  if (query.kind !== void 0 && item.kind !== query.kind) return false;
  if (query.groupId !== void 0 && item.groupId !== query.groupId) return false;
  if (query.favorite !== void 0 && item.isFavorite !== query.favorite) {
    return false;
  }
  if (query.pinned !== void 0 && item.isPinned !== query.pinned) return false;
  if (query.group === "favorite" && !item.isFavorite) return false;
  if (
    query.group !== void 0 &&
    query.group !== "all" &&
    query.group !== "favorite" &&
    item.kind !== query.group
  ) {
    return false;
  }

  return true;
}

function compareClipboardItems(
  left: ClipboardItem,
  right: ClipboardItem,
  sort: ClipboardItemSort | undefined,
) {
  if (left.isPinned !== right.isPinned) return left.isPinned ? -1 : 1;

  let primary = 0;
  if (sort === "createdAtDesc") {
    primary = compareDateDescending(left.createdAt, right.createdAt);
  } else if (sort === "useCountDesc") {
    primary = right.useCount - left.useCount;
    if (primary === 0) {
      primary = compareDateDescending(left.createdAt, right.createdAt);
    }
  } else {
    primary = compareDateDescending(left.updatedAt, right.updatedAt);
    if (primary === 0) {
      primary = compareDateDescending(left.createdAt, right.createdAt);
    }
  }
  if (primary !== 0) return primary;

  if (left.id === right.id) return 0;
  return left.id < right.id ? -1 : 1;
}

function compareDateDescending(left: string, right: string) {
  return Date.parse(right) - Date.parse(left);
}
