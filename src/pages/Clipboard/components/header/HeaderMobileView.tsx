import type { MenuProps } from "antd";
import type { ChangeEvent, FC } from "react";
import { useEffect, useRef } from "react";
import ClipboardGroupIcon from "@/components/ClipboardGroupIcon";
import { parseGroupIcon } from "@/components/ClipboardGroupPopover";
import Dropdown, { type DropdownMenuItems } from "@/components/Dropdown";
import { clipboardViewState } from "@/stores/clipboardView";
import type {
  ClipboardCategory,
  ClipboardGroupRecord,
  ClipboardRange,
} from "@/types/clipboard";
import { cn } from "@/utils/cn";
import SearchInput from "../SearchInput";
import SyncStatusIcons from "../SyncStatusIcons";
import TransferCenter from "../TransferCenter";
import { MORE_ACTION_TRIGGER } from "./useHeaderController";

const MOBILE_CATEGORY_CHIPS: Array<{
  category: ClipboardCategory;
  icon: string;
  label: string;
}> = [
  { category: "text", icon: "i-lucide:type", label: "文本" },
  { category: "image", icon: "i-lucide:image", label: "图片" },
  { category: "files", icon: "i-lucide:folder", label: "文件" },
];

interface HeaderMobileViewProps {
  category: ClipboardCategory | null;
  customGroups: ClipboardGroupRecord[];
  groupId: string | null;
  isAllActive: boolean;
  isFavoriteActive: boolean;
  moreMenuItems: DropdownMenuItems;
  onKeywordChange: (event: ChangeEvent<HTMLInputElement>) => void;
  onMoreMenuClick: MenuProps["onClick"];
  onSelectAll: () => void;
  onSelectCustomGroup: (id: string) => void;
  onSelectFavorite: () => void;
  range: ClipboardRange;
  searchBlurToken: number;
  searchClearToken: number;
  searchFocusCursor: "auto" | "end";
  searchFocusToken: number;
  searchHandoffSessionId: number | null;
  searchValue: string;
}

/** 渲染移动端剪贴板顶部栏、搜索框与横向分组滑块。 */
const HeaderMobileView: FC<HeaderMobileViewProps> = (props) => {
  const {
    category,
    customGroups,
    groupId,
    isAllActive,
    isFavoriteActive,
    moreMenuItems,
    onKeywordChange,
    onMoreMenuClick,
    onSelectAll,
    onSelectCustomGroup,
    onSelectFavorite,
    range,
    searchBlurToken,
    searchClearToken,
    searchFocusCursor,
    searchFocusToken,
    searchHandoffSessionId,
    searchValue,
  } = props;

  const mobileGroupsRef = useRef<HTMLDivElement>(null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: 分类状态变化后需要滚动到本次渲染产生的选中按钮。
  useEffect(() => {
    const container = mobileGroupsRef.current;
    const active = container?.querySelector<HTMLElement>(
      '[aria-current="page"]',
    );
    active?.scrollIntoView({
      behavior: "smooth",
      block: "nearest",
      inline: "center",
    });
  }, [groupId, range, category]);

  return (
    <div className="flex shrink-0 select-none flex-col gap-2 px-3 pt-1 pb-2">
      <div className="flex h-10 items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <img
            alt=""
            className="size-8 shrink-0 object-contain"
            draggable={false}
            src="/logo.png"
          />
          <span className="truncate font-semibold text-ant-text text-lg">
            EcoPaste
          </span>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <SyncStatusIcons compact />
          <TransferCenter compact />

          <Dropdown
            menu={{ items: moreMenuItems, onClick: onMoreMenuClick }}
            trigger={MORE_ACTION_TRIGGER}
          >
            <button
              className="group flex size-8 cursor-pointer items-center justify-center rounded-full border-0 bg-transparent p-0 transition-colors hover:bg-ant-fill-tertiary"
              type="button"
            >
              <i className="i-lucide:more-vertical size-4 text-ant-tertiary transition-colors group-hover:text-ant-text" />
            </button>
          </Dropdown>
        </div>
      </div>

      <SearchInput
        allowClear
        blurToken={searchBlurToken}
        className="w-full"
        clearToken={searchClearToken}
        focusCursor={searchFocusCursor}
        focusToken={searchFocusToken}
        handoffSessionId={searchHandoffSessionId}
        onChange={onKeywordChange}
        placeholder="搜索剪贴板历史..."
        size="middle"
        value={searchValue}
      />

      <div
        className="no-scrollbar -mx-3 flex items-center gap-1.5 overflow-x-auto px-3 py-0.5"
        ref={mobileGroupsRef}
      >
        <button
          aria-current={isAllActive && !category ? "page" : void 0}
          className={cn(
            "flex shrink-0 cursor-pointer items-center gap-1.5 rounded-full px-3.5 py-1.5 font-medium text-xs transition-all",
            isAllActive && !category
              ? "bg-[#007AFF] text-white shadow-xs"
              : "bg-white text-neutral-600 dark:bg-neutral-800 dark:text-neutral-300",
          )}
          onClick={onSelectAll}
          type="button"
        >
          <i className="i-lucide:clock size-3.5" />
          <span>全部</span>
        </button>

        <button
          aria-current={isFavoriteActive ? "page" : void 0}
          className={cn(
            "flex shrink-0 cursor-pointer items-center gap-1.5 rounded-full px-3.5 py-1.5 font-medium text-xs transition-all",
            isFavoriteActive
              ? "bg-[#007AFF] text-white shadow-xs"
              : "bg-white text-neutral-600 dark:bg-neutral-800 dark:text-neutral-300",
          )}
          onClick={onSelectFavorite}
          type="button"
        >
          <i className="i-lucide:star size-3.5 fill-current" />
          <span>收藏</span>
        </button>

        {MOBILE_CATEGORY_CHIPS.map((chip) => {
          const isCurrent = category === chip.category && !groupId;
          return (
            <button
              aria-current={isCurrent ? "page" : void 0}
              className={cn(
                "flex shrink-0 cursor-pointer items-center gap-1.5 rounded-full px-3.5 py-1.5 font-medium text-xs transition-all",
                isCurrent
                  ? "bg-[#007AFF] text-white shadow-xs"
                  : "bg-white text-neutral-600 dark:bg-neutral-800 dark:text-neutral-300",
              )}
              key={chip.category}
              onClick={() => {
                clipboardViewState.range = "all";
                clipboardViewState.groupId = null;
                clipboardViewState.category = chip.category;
              }}
              type="button"
            >
              <i className={cn(chip.icon, "size-3.5")} />
              <span>{chip.label}</span>
            </button>
          );
        })}

        {customGroups.map((group) => {
          const isCurrent = groupId === group.id;
          const { color, icon } = parseGroupIcon(group.icon);
          return (
            <button
              aria-current={isCurrent ? "page" : void 0}
              className={cn(
                "flex shrink-0 cursor-pointer items-center gap-1.5 rounded-full px-3.5 py-1.5 font-medium text-xs transition-all",
                isCurrent
                  ? "bg-[#007AFF] text-white shadow-xs"
                  : "bg-white text-neutral-600 dark:bg-neutral-800 dark:text-neutral-300",
              )}
              key={group.id}
              onClick={() => {
                onSelectCustomGroup(group.id);
              }}
              type="button"
            >
              {color ? (
                <span
                  className="size-2 shrink-0 rounded-full"
                  style={{ backgroundColor: color }}
                />
              ) : null}
              {icon ? (
                <ClipboardGroupIcon
                  className="size-3.5 shrink-0 text-current"
                  icon={icon}
                />
              ) : null}
              <span>{group.name}</span>
            </button>
          );
        })}
      </div>
    </div>
  );
};

export default HeaderMobileView;
