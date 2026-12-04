import { useEventListener } from "ahooks";
import type { FC } from "react";
import { useCallback, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Virtuoso, type VirtuosoHandle } from "react-virtuoso";
import { useSnapshot } from "valtio";
import {
  downloadRemoteFiles,
  getClipboardPreviewPayload,
  openAndroidClipboardFile,
  saveAndroidClipboardFile,
} from "@/commands";
import { buildItemActionLabels } from "@/constants/itemActions";
import type { useClipboardItems } from "@/hooks/useClipboardItems";
import {
  getClipboardItemActivity,
  hasActiveClipboardItemDownload,
} from "@/stores/clipboardItemActivity";
import { clipboardViewState } from "@/stores/clipboardView";
import { settingsState } from "@/stores/settings";
import type {
  ClipboardGroupRecord,
  ClipboardItem,
  FileEntry,
} from "@/types/clipboard";
import { isMobile } from "@/utils/is";
import { useClipboardPreviewController } from "../hooks/useClipboardPreviewController";
import { useClipboardSyncStatuses } from "../hooks/useClipboardSyncStatuses";
import AndroidFileDetailsDrawer from "./AndroidFileDetailsDrawer";
import type { ClipboardListProps } from "./ClipboardList";
import {
  ListEmptyState,
  ListLoadingState,
  ListPlaceholderItem,
} from "./list/ListEmptyState";
import ListItemRow from "./list/ListItemRow";
import { hasOneOpenableFile } from "./list/listHelpers";
import { useListItemActions } from "./list/useListItemActions";
import { useListKeyboardNav } from "./list/useListKeyboardNav";
import { useListLifecycleSync } from "./list/useListLifecycleSync";
import NoteModal from "./NoteModal";

interface ListProps extends ClipboardListProps {
  items: ReturnType<typeof useClipboardItems>;
  onMounted: () => void;
}

/**
 * 剪贴板历史列表：虚拟滚动 + 分类型卡片 + 可视范围分页加载，
 * 跟随关键词（Header 已防抖）检索。
 */
const List: FC<ListProps> = (props) => {
  const { active = true, items, onMounted, view } = props;
  const { t } = useTranslation("clipboard");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [firstVisibleIndex, setFirstVisibleIndex] = useState(0);
  const [isModifierPressed, setIsModifierPressed] = useState(false);
  const [customGroups, setCustomGroups] = useState<ClipboardGroupRecord[]>([]);
  const [noteTarget, setNoteTarget] = useState<ClipboardItem | null>(null);
  const [fileDetailsTarget, setFileDetailsTarget] =
    useState<ClipboardItem | null>(null);
  const [fileDetailsEntries, setFileDetailsEntries] = useState<FileEntry[]>([]);
  const [fileActionKey, setFileActionKey] = useState<string | null>(null);

  const listContainerRef = useRef<HTMLDivElement>(null);
  const virtuosoRef = useRef<VirtuosoHandle>(null);
  const isAtTopRef = useRef(true);
  const itemElementMapRef = useRef(new Map<string, HTMLDivElement>());
  const cardKeyboardModeRef = useRef(false);
  const pendingCardFocusRef = useRef<string | null>(null);
  const fileDetailsRequestRef = useRef(0);
  const pendingScrollAlignRef = useRef<{
    index: number;
    itemId: string;
  } | null>(null);

  useEventListener(
    "wheel",
    (event: WheelEvent) => {
      // 鼠标滚轮垂直滚动（deltaY）自动转换为横向卡片列表平滑滚动
      if (Math.abs(event.deltaY) > 0 && Math.abs(event.deltaX) === 0) {
        event.preventDefault();
        const scroller = listContainerRef.current?.querySelector(
          '[data-virtuoso-scroller="true"]',
        ) as HTMLElement | null;
        if (scroller) {
          scroller.scrollLeft += event.deltaY;
        } else if (virtuosoRef.current) {
          virtuosoRef.current.scrollBy({ left: event.deltaY });
        }
      }
    },
    {
      passive: false,
      target: listContainerRef,
    },
  );

  const snapshot = useSnapshot(clipboardViewState);
  const settings = useSnapshot(settingsState);
  const { keyword } = snapshot;
  const category = view ? view.category : snapshot.category;
  const groupId = view ? view.groupId : snapshot.groupId;
  const range = view ? view.range : snapshot.range;
  const autoPaste = settings.clipboard.content.autoPaste;
  const middleClick = settings.clipboard.content.middleClick;
  const sort = settings.clipboard.content.sort;
  const redactSecrets = settings.clipboard.sensitive.redactSecrets;
  const quickActions = settings.clipboard.content.itemActions;
  const alwaysShowItemActions =
    settings.clipboard.content.alwaysShowItemActions;
  const deleteFavoriteItems = settings.clipboard.content.deleteFavoriteItems;
  const deletePinnedItems = settings.clipboard.content.deletePinnedItems;
  const deleteFavoriteItemsOnlyInFavoriteGroup =
    settings.clipboard.content.deleteFavoriteItemsOnlyInFavoriteGroup;
  const { fileMaxCount } = settings.clipboard.display;
  const showOriginalPreview = settings.clipboard.content.showOriginalPreview;
  const quickActionLabels = buildItemActionLabels(t);

  const {
    findItemById,
    getItem,
    getItemIndexById,
    loadRange,
    loadedInitial,
    loadedItems,
    loading,
    patchItemById,
    reloadCurrentRange,
    removeItemById,
    total,
  } = items;

  const computeClipboardItemKey = useCallback(
    (index: number) => {
      return getItem(index)?.id ?? `placeholder-${index}`;
    },
    [getItem],
  );

  /** 读取当前选中项。无显式选中时，优先取当前可视范围第一项。 */
  function getActiveItem() {
    if (total === 0) return null;

    if (selectedId === null) {
      return getItem(firstVisibleIndex) ?? getItem(0);
    }

    return findItemById(selectedId);
  }

  useClipboardSyncStatuses(loadedItems, active);
  const {
    closeHoverPreviewForScroll,
    closePreview,
    handleItemPointerEnter,
    handleItemPointerLeave,
    handleItemPointerMove,
    handleKeyboardPreviewMove,
    handlePreviewAreaPointerLeave,
    handlePreviewSpaceDown,
    previewSession,
  } = useClipboardPreviewController({
    getActiveItem,
    itemElementMapRef,
    onHoverSelect: () => {},
  });

  const { consumeDeferredReloadAtTop } = useListLifecycleSync({
    active,
    cardKeyboardModeRef,
    category,
    closePreview,
    fileMaxCount,
    groupId,
    isAtTopRef,
    itemElementMapRef,
    items,
    keyword,
    onMounted,
    pendingCardFocusRef,
    pendingScrollAlignRef,
    range,
    redactSecrets,
    setCustomGroups,
    setSelectedId,
    sort,
    virtuosoRef,
  });

  const {
    canDeleteItem,
    handleCloseNote,
    handleNoteSaved,
    handleOpenNote,
    handleShortcutDelete,
    handleShortcutOpen,
    handleShortcutToggleFavorite,
    handleTogglePinned,
  } = useListItemActions({
    active,
    closePreview,
    deleteFavoriteItems,
    deleteFavoriteItemsOnlyInFavoriteGroup,
    deletePinnedItems,
    findItemById,
    firstVisibleIndex,
    getItem,
    getItemIndexById,
    groupId,
    keyword,
    patchItemById,
    previewItemId: previewSession?.itemId,
    range,
    reloadCurrentRange,
    removeItemById,
    selectedId,
    setNoteTarget,
    setSelectedId,
  });

  useListKeyboardNav({
    active,
    cardKeyboardModeRef,
    closePreview,
    firstVisibleIndex,
    getActiveItem,
    getItem,
    getItemIndexById,
    handleKeyboardPreviewMove,
    handleOpenNote,
    handlePreviewSpaceDown,
    handleShortcutDelete,
    handleShortcutOpen,
    handleShortcutToggleFavorite,
    handleTogglePinned,
    itemElementMapRef,
    loadRange,
    pendingCardFocusRef,
    previewItemId: previewSession?.itemId,
    selectedId,
    setIsModifierPressed,
    setSelectedId,
    total,
    virtuosoRef,
  });

  /** 注册虚拟列表项对应的 DOM 节点，预览打开时用它采集 anchor rect。 */
  const registerItemElement = (id: string) => {
    return (node: HTMLDivElement | null) => {
      if (node) {
        itemElementMapRef.current.set(id, node);
        const pendingAlign = pendingScrollAlignRef.current;
        if (pendingAlign?.itemId === id) {
          pendingScrollAlignRef.current = null;
          window.requestAnimationFrame(() => {
            if (itemElementMapRef.current.get(id) !== node) return;

            virtuosoRef.current?.scrollToIndex({
              align: "center",
              behavior: "auto",
              index: pendingAlign.index,
            });
            if (
              cardKeyboardModeRef.current &&
              pendingCardFocusRef.current === id
            ) {
              pendingCardFocusRef.current = null;
            }
            node.focus({ preventScroll: true });
          });
          return;
        }
        if (cardKeyboardModeRef.current && pendingCardFocusRef.current === id) {
          window.requestAnimationFrame(() => {
            if (
              !cardKeyboardModeRef.current ||
              pendingCardFocusRef.current !== id ||
              itemElementMapRef.current.get(id) !== node
            ) {
              return;
            }

            pendingCardFocusRef.current = null;
            node.focus({ preventScroll: true });
          });
        }
        return;
      }

      itemElementMapRef.current.delete(id);
    };
  };

  const handleRangeChanged = ({
    endIndex,
    startIndex,
  }: {
    startIndex: number;
    endIndex: number;
  }) => {
    setFirstVisibleIndex(startIndex);
    closeHoverPreviewForScroll();
    loadRange(startIndex, endIndex);
  };

  const handleAtTopStateChange = (atTop: boolean) => {
    isAtTopRef.current = atTop;
    if (!atTop) return;

    consumeDeferredReloadAtTop();
  };

  async function handleOpenAndroidFile(item: ClipboardItem, index: number) {
    const key = `open:${item.id}:${index}`;
    setFileActionKey(key);
    try {
      await openAndroidClipboardFile(item.id, index);
    } catch {
      // 命令层已统一显示错误。
    } finally {
      setFileActionKey(null);
    }
  }

  async function handleSaveAndroidFile(item: ClipboardItem, index: number) {
    const key = `save:${item.id}:${index}`;
    setFileActionKey(key);
    try {
      await saveAndroidClipboardFile(item.id, index);
    } catch {
      // 命令层已统一显示错误。
    } finally {
      setFileActionKey(null);
    }
  }

  /** 先显示卡片已有数据，再复用预览接口补齐最多 64 个文件条目。 */
  async function showAndroidFileDetails(item: ClipboardItem) {
    const requestId = fileDetailsRequestRef.current + 1;
    fileDetailsRequestRef.current = requestId;
    setFileDetailsTarget(item);
    setFileDetailsEntries(item.fileEntries ?? []);

    try {
      const payload = await getClipboardPreviewPayload(item.id);
      if (fileDetailsRequestRef.current !== requestId || !payload) return;

      setFileDetailsEntries(payload.files);
    } catch {
      // 命令层已统一显示错误，已加载的卡片条目仍可操作。
    }
  }

  function handleMobileItemOpen(item: ClipboardItem) {
    if (item.kind === "image" || hasOneOpenableFile(item)) {
      void handleOpenAndroidFile(item, 0);
      return;
    }

    void showAndroidFileDetails(item);
  }

  function handleMobileItemSave(item: ClipboardItem) {
    if (item.remoteFileState) {
      if (
        item.remoteFileState === "available" &&
        !hasActiveClipboardItemDownload(item.id)
      ) {
        void downloadRemoteFiles(item.id);
      }
      return;
    }
    if (item.kind === "image" || hasOneOpenableFile(item)) {
      void handleSaveAndroidFile(item, 0);
      return;
    }

    void showAndroidFileDetails(item);
  }

  function handleCloseFileDetails() {
    fileDetailsRequestRef.current += 1;
    setFileDetailsTarget(null);
    setFileDetailsEntries([]);
  }

  function renderItemContent(index: number) {
    const item = getItem(index);
    if (!item) return <ListPlaceholderItem />;

    const cardSelected =
      selectedId === null
        ? index === firstVisibleIndex
        : item.id === selectedId;

    return (
      <ListItemRow
        alwaysShowItemActions={alwaysShowItemActions}
        autoPaste={autoPaste}
        canDeleteItem={canDeleteItem}
        cardSelected={cardSelected}
        firstVisibleIndex={firstVisibleIndex}
        index={index}
        isModifierPressed={isModifierPressed}
        item={item}
        middleClick={middleClick}
        onClosePreview={closePreview}
        onDelete={handleShortcutDelete}
        onMobileItemOpen={handleMobileItemOpen}
        onMobileItemSave={handleMobileItemSave}
        onOpenNote={handleOpenNote}
        onPointerEnterItem={handleItemPointerEnter}
        onPointerLeaveItem={handleItemPointerLeave}
        onPointerMoveItem={handleItemPointerMove}
        onSelect={setSelectedId}
        onToggleFavorite={handleShortcutToggleFavorite}
        onTogglePinned={handleTogglePinned}
        previewItemId={previewSession?.itemId}
        quickActionLabels={quickActionLabels}
        quickActions={quickActions}
        registerItemElement={registerItemElement}
        showOriginalPreview={showOriginalPreview}
      />
    );
  }

  if (loading && !loadedInitial) {
    return <ListLoadingState />;
  }

  if (loadedInitial && total === 0) {
    return (
      <ListEmptyState
        category={category}
        customGroups={customGroups}
        groupId={groupId}
        keyword={keyword}
        range={range}
      />
    );
  }

  return (
    <div
      className="relative size-full overflow-hidden"
      onPointerLeave={handlePreviewAreaPointerLeave}
      ref={listContainerRef}
      role="listbox"
    >
      <Virtuoso
        atTopStateChange={handleAtTopStateChange}
        className="no-scrollbar"
        computeItemKey={computeClipboardItemKey}
        context={loadedItems}
        horizontalDirection={!isMobile()}
        itemContent={renderItemContent}
        rangeChanged={handleRangeChanged}
        ref={virtuosoRef}
        style={{
          height: "100%",
          paddingBottom: isMobile() ? "var(--mobile-safe-area-bottom)" : 0,
          paddingLeft: isMobile() ? 0 : 16,
          paddingRight: isMobile() ? 0 : 16,
          width: "100%",
        }}
        totalCount={total}
      />

      <NoteModal
        item={noteTarget}
        onClose={handleCloseNote}
        onSaved={handleNoteSaved}
      />
      <AndroidFileDetailsDrawer
        busyKey={fileActionKey}
        downloadedExternally={
          fileDetailsTarget !== null &&
          getClipboardItemActivity(fileDetailsTarget.id).syncStatus
            ?.localState === "external"
        }
        entries={fileDetailsEntries}
        item={fileDetailsTarget}
        onClose={handleCloseFileDetails}
        onOpen={(item, index) => {
          void handleOpenAndroidFile(item, index);
        }}
        onSave={(item, index) => {
          void handleSaveAndroidFile(item, index);
        }}
      />
    </div>
  );
};

export default List;
