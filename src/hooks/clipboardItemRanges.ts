import type { ClipboardItem } from "@/types/clipboard";

export const CLIPBOARD_PAGE_SIZE = 30;
export const CLIPBOARD_PRELOAD_ROWS = 30;
export const CLIPBOARD_CACHE_MAX_ROWS = 180;
const CLIPBOARD_CACHE_KEEP_RADIUS = 90;

export interface ClipboardItemsRange {
  end: number;
  start: number;
}

/**
 * 从目标范围扣除已加载行和在途请求，合并相邻缺口，避免重复读取重叠的预加载区域。
 */
export function getMissingClipboardRanges(
  items: ReadonlyMap<number, unknown>,
  loadingRanges: readonly ClipboardItemsRange[],
  target: ClipboardItemsRange,
): ClipboardItemsRange[] {
  const missing: ClipboardItemsRange[] = [];
  let start: number | null = null;

  for (let index = target.start; index <= target.end; index += 1) {
    const covered =
      items.has(index) ||
      loadingRanges.some((range) => {
        return range.start <= index && index <= range.end;
      });

    if (!covered) {
      if (start === null) start = index;
      continue;
    }

    if (start !== null) {
      missing.push({ end: index - 1, start });
      start = null;
    }
  }

  if (start !== null) missing.push({ end: target.end, start });

  return missing;
}

/** 将原始行范围按页对齐并裁剪到已知总数边界。 */
export function normalizeClipboardFetchRange(
  rawStartIndex: number,
  rawEndIndex: number,
  total: number,
): ClipboardItemsRange | null {
  if (rawEndIndex < 0) return null;

  const maxKnownIndex = total > 0 ? total - 1 : Math.max(0, rawEndIndex);
  const clampedStart = Math.max(0, Math.min(rawStartIndex, maxKnownIndex));
  const clampedEnd = Math.max(
    clampedStart,
    Math.min(rawEndIndex, maxKnownIndex),
  );
  const start =
    Math.floor(clampedStart / CLIPBOARD_PAGE_SIZE) * CLIPBOARD_PAGE_SIZE;
  const end =
    Math.ceil((clampedEnd + 1) / CLIPBOARD_PAGE_SIZE) * CLIPBOARD_PAGE_SIZE - 1;

  return {
    end: total > 0 ? Math.min(end, total - 1) : end,
    start,
  };
}

/** 判断指定行范围是否已完整存在于缓存中。 */
export function isClipboardRangeLoaded(
  items: Map<number, ClipboardItem>,
  range: ClipboardItemsRange,
) {
  for (let index = range.start; index <= range.end; index += 1) {
    if (!items.has(index)) return false;
  }

  return true;
}

/** 裁剪超出可视中心半径的缓存行，同时保留顶部连续置顶记录。 */
export function trimClipboardItemsCache(
  items: Map<number, ClipboardItem>,
  viewRange: ClipboardItemsRange,
  total: number,
) {
  for (const [index] of items) {
    if (index >= total) items.delete(index);
  }

  if (items.size <= CLIPBOARD_CACHE_MAX_ROWS) return;

  const center = Math.floor((viewRange.start + viewRange.end) / 2);
  const keepStart = Math.max(0, center - CLIPBOARD_CACHE_KEEP_RADIUS);
  const keepEnd = Math.min(total - 1, center + CLIPBOARD_CACHE_KEEP_RADIUS);
  const leadingPinnedEnd = getLeadingPinnedEnd(items);

  for (const [index] of items) {
    if (index <= leadingPinnedEnd) continue;
    if (index < keepStart || index > keepEnd) items.delete(index);
  }
}

function getLeadingPinnedEnd(items: Map<number, ClipboardItem>) {
  let index = 0;
  let lastPinnedIndex = -1;

  while (true) {
    const item = items.get(index);
    if (!item?.isPinned) return lastPinnedIndex;

    lastPinnedIndex = index;
    index += 1;
  }
}
