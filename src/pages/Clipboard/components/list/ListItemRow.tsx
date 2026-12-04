import type {
  FC,
  MouseEvent as ReactMouseEvent,
  PointerEvent as ReactPointerEvent,
} from "react";
import { useTranslation } from "react-i18next";
import {
  openClipboardItemLink,
  pasteClipboardItem,
  revealClipboardItem,
  writeToClipboard,
} from "@/commands";
import type { ItemActionLabels } from "@/constants/itemActions";
import type { ClipboardItem } from "@/types/clipboard";
import type { ItemAction, Settings } from "@/types/settings";
import { cn } from "@/utils/cn";
import { isMobile } from "@/utils/is";
import ClipboardCard from "../cards/ClipboardCard";
import {
  getAllowedClipboardActions,
  getAllowedItemActions,
  KEY_HINTS,
  requestRemoteFileDownload,
  shouldInterceptForRemoteDownload,
} from "./listHelpers";

interface ListItemRowProps {
  alwaysShowItemActions: boolean;
  autoPaste: Settings["clipboard"]["content"]["autoPaste"];
  canDeleteItem: (item: ClipboardItem) => boolean;
  cardSelected: boolean;
  index: number;
  firstVisibleIndex: number;
  isModifierPressed: boolean;
  item: ClipboardItem;
  middleClick: Settings["clipboard"]["content"]["middleClick"];
  onClosePreview: (reason: string) => void;
  onDelete: (id: string) => Promise<void>;
  onMobileItemOpen: (item: ClipboardItem) => void;
  onMobileItemSave: (item: ClipboardItem) => void;
  onOpenNote: (item: ClipboardItem, reason: string) => void;
  onPointerEnterItem: (
    item: ClipboardItem,
    event: ReactPointerEvent<HTMLDivElement>,
  ) => void;
  onPointerLeaveItem: () => void;
  onPointerMoveItem: (
    item: ClipboardItem,
    event: ReactPointerEvent<HTMLDivElement>,
  ) => void;
  onSelect: (id: string) => void;
  onToggleFavorite: (id: string) => Promise<void>;
  onTogglePinned: (id: string) => Promise<void>;
  previewItemId?: string | null;
  quickActionLabels: ItemActionLabels;
  quickActions: readonly ItemAction[];
  registerItemElement: (id: string) => (node: HTMLDivElement | null) => void;
  showOriginalPreview: boolean;
}

/** 渲染单个剪贴板卡片行并处理鼠标/触控点击与快捷动作。 */
const ListItemRow: FC<ListItemRowProps> = (props) => {
  const {
    alwaysShowItemActions,
    autoPaste,
    canDeleteItem,
    cardSelected,
    firstVisibleIndex,
    index,
    isModifierPressed,
    item,
    middleClick,
    onClosePreview,
    onDelete,
    onMobileItemOpen,
    onMobileItemSave,
    onOpenNote,
    onPointerEnterItem,
    onPointerLeaveItem,
    onPointerMoveItem,
    onSelect,
    onToggleFavorite,
    onTogglePinned,
    previewItemId,
    quickActionLabels,
    quickActions,
    registerItemElement,
    showOriginalPreview,
  } = props;

  const { t } = useTranslation("clipboard");

  const relativeIndex = index - firstVisibleIndex;
  const hintKey =
    relativeIndex >= 0 && relativeIndex < 10
      ? KEY_HINTS[relativeIndex]
      : void 0;

  const handlePointerEnter = (event: ReactPointerEvent<HTMLDivElement>) => {
    onPointerEnterItem(item, event);
  };

  const handlePointerLeave = () => {
    onPointerLeaveItem();
  };

  const handlePointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    onPointerMoveItem(item, event);
  };

  const handleQuickPaste = () => {
    if (requestRemoteFileDownload(item)) return;
    onClosePreview("quickPaste");
    pasteClipboardItem(item.id, false);
  };

  const handleOpenLink = () => {
    onClosePreview("openLink");
    openClipboardItemLink(item.id, item.subKind === "email");
  };

  const handleQuickAction = async (action: ItemAction) => {
    if (action === "delete" && !canDeleteItem(item)) return;

    switch (action) {
      case "paste":
        onClosePreview("quickPaste");
        await pasteClipboardItem(item.id, false);
        return;
      case "pastePlain":
        onClosePreview("quickPastePlain");
        await pasteClipboardItem(item.id, true);
        return;
      case "pastePath":
        onClosePreview("quickPastePath");
        await pasteClipboardItem(item.id, true);
        return;
      case "copy":
        if (previewItemId === item.id) onClosePreview("quickCopy");
        await writeToClipboard(item.id, false);
        return;
      case "copyPlain":
        if (previewItemId === item.id) onClosePreview("quickCopyPlain");
        await writeToClipboard(item.id, true);
        return;
      case "openLink":
        if (previewItemId === item.id) onClosePreview("quickOpenLink");
        await openClipboardItemLink(item.id, false);
        return;
      case "sendEmail":
        if (previewItemId === item.id) onClosePreview("quickSendEmail");
        await openClipboardItemLink(item.id, true);
        return;
      case "reveal":
        if (previewItemId === item.id) onClosePreview("quickReveal");
        await revealClipboardItem(item.id);
        return;
      case "note":
        onOpenNote(item, "editNote");
        return;
      case "pinItem":
        await onTogglePinned(item.id);
        return;
      case "star":
        await onToggleFavorite(item.id);
        return;
      case "delete":
        await onDelete(item.id);
        return;
    }
  };

  const handleMouseDown = (event: ReactMouseEvent<HTMLDivElement>) => {
    if (shouldInterceptForRemoteDownload(item)) {
      if (event.button === 1) event.preventDefault();
      if (event.button === 0) {
        onSelect(item.id);
        requestRemoteFileDownload(item);
      }
      return;
    }
    if (event.button !== 0) {
      if (event.button !== 1) return;

      event.preventDefault();

      if (middleClick === "singleClickPaste") {
        onSelect(item.id);
        onClosePreview("middleClickPaste");
        pasteClipboardItem(item.id, false);
        return;
      }

      if (middleClick === "singleClickPastePlain") {
        onSelect(item.id);
        onClosePreview("middleClickPastePlain");
        pasteClipboardItem(item.id, true);
        return;
      }

      if (middleClick === "singleClickCopy") {
        onSelect(item.id);
        onClosePreview("middleClickCopy");
        writeToClipboard(item.id, false);
        return;
      }

      if (middleClick === "singleClickCopyPlain") {
        onSelect(item.id);
        onClosePreview("middleClickCopyPlain");
        writeToClipboard(item.id, true);
      }

      return;
    }

    onSelect(item.id);

    if (autoPaste === "singleClickPaste") {
      onClosePreview("singleClickPaste");
      pasteClipboardItem(item.id, false);
      return;
    }

    if (autoPaste === "singleClickCopy") {
      onClosePreview("singleClickCopy");
      writeToClipboard(item.id, false);
    }
  };

  const handleMobileClick = () => {
    onSelect(item.id);
    if (requestRemoteFileDownload(item)) return;
    if (item.kind !== "text") {
      onMobileItemOpen(item);
      return;
    }

    onClosePreview("mobileSingleClickPaste");
    pasteClipboardItem(item.id, false);
  };

  const handleAuxClick = (event: ReactMouseEvent<HTMLDivElement>) => {
    if (event.button !== 1) return;

    event.preventDefault();
  };

  const handleDoubleClick = () => {
    if (shouldInterceptForRemoteDownload(item)) return;
    if (autoPaste === "doubleClickPaste") {
      onClosePreview("doubleClickPaste");
      pasteClipboardItem(item.id, false);
      return;
    }

    if (autoPaste === "doubleClickCopy") {
      onClosePreview("doubleClickCopy");
      writeToClipboard(item.id, false);
    }
  };

  const availableActions = getAllowedClipboardActions(
    item.availableActions,
    item,
    canDeleteItem,
  );
  const visibleQuickActions = getAllowedItemActions(
    quickActions,
    item,
    canDeleteItem,
  );
  const mobileCard = isMobile();

  return (
    <div
      className={cn(
        mobileCard
          ? "w-full px-3 py-1"
          : "flex aspect-square h-full min-w-0 shrink-0 items-center px-[6px] pt-0 pb-2.5",
      )}
    >
      <div
        className={cn(
          mobileCard
            ? "w-full"
            : "clipboard-card-selection-shell relative size-full transition-all duration-150",
          !mobileCard &&
            (cardSelected
              ? "z-10 bg-[#007AFF] shadow-[0_3px_16px_rgba(0,122,255,0.22)]"
              : "bg-transparent"),
        )}
      >
        <ClipboardCard
          alwaysShowItemActions={alwaysShowItemActions}
          availableActions={availableActions}
          hintKey={hintKey}
          isLinkActive={isModifierPressed}
          isSelected={cardSelected}
          item={item}
          mobileSaveLabel={t("fileAccess.saveAs")}
          onAuxClick={handleAuxClick}
          onClick={mobileCard ? handleMobileClick : void 0}
          onDoubleClick={handleDoubleClick}
          onMobileSave={() => {
            onMobileItemSave(item);
          }}
          onMouseDown={mobileCard ? void 0 : handleMouseDown}
          onOpenLink={handleOpenLink}
          onPointerEnter={handlePointerEnter}
          onPointerLeave={handlePointerLeave}
          onPointerMove={handlePointerMove}
          onQuickAction={handleQuickAction}
          onQuickPaste={hintKey ? handleQuickPaste : void 0}
          quickActionLabels={quickActionLabels}
          quickActions={visibleQuickActions}
          rootRef={registerItemElement(item.id)}
          showOriginalOnHover={showOriginalPreview}
        />
      </div>
    </div>
  );
};

export default ListItemRow;
