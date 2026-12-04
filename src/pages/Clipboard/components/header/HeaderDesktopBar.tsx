import type { MenuProps } from "antd";
import type { ChangeEvent, FC } from "react";
import { useTranslation } from "react-i18next";
import ClipboardGroupIcon from "@/components/ClipboardGroupIcon";
import ClipboardGroupPopover, {
  parseGroupIcon,
} from "@/components/ClipboardGroupPopover";
import Dropdown, { type DropdownMenuItems } from "@/components/Dropdown";
import Tooltip from "@/components/Tooltip";
import { toggleClipboardWindowPinned } from "@/stores/clipboardPin";
import type {
  ClipboardGroupInput,
  ClipboardGroupRecord,
} from "@/types/clipboard";
import { cn } from "@/utils/cn";
import { isMobile } from "@/utils/is";
import SearchInput from "../SearchInput";
import SyncStatusIcons from "../SyncStatusIcons";
import TransferCenter from "../TransferCenter";
import { MORE_ACTION_TRIGGER } from "./useHeaderController";

interface HeaderDesktopBarProps {
  customGroups: ClipboardGroupRecord[];
  groupId: string | null;
  isAllActive: boolean;
  isFavoriteActive: boolean;
  isPinned: boolean;
  moreMenuItems: DropdownMenuItems;
  onClearClipboardItems: () => Promise<void>;
  onClosePopover: () => void;
  onCloseSearchBar: () => void;
  onDeleteGroup: (group: ClipboardGroupRecord) => void;
  onEditGroup: (group: ClipboardGroupRecord) => void;
  onFocusSearch: () => void;
  onGroupPopoverSubmit: (input: ClipboardGroupInput) => Promise<void>;
  onKeywordChange: (event: ChangeEvent<HTMLInputElement>) => void;
  onMoreMenuClick: MenuProps["onClick"];
  onOpenCreateGroup: () => void;
  onSelectAll: () => void;
  onSelectCustomGroup: (id: string) => void;
  onSelectFavorite: () => void;
  popoverGroup: ClipboardGroupRecord | null;
  popoverMode: "create" | "edit";
  popoverOpen: boolean;
  searchBlurToken: number;
  searchClearToken: number;
  searchFocusCursor: "auto" | "end";
  searchFocusToken: number;
  searchHandoffSessionId: number | null;
  searchOpen: boolean;
  searchValue: string;
}

/** 渲染桌面端剪贴板顶部栏：搜索框、居中画板切换栏及右侧状态操作区。 */
const HeaderDesktopBar: FC<HeaderDesktopBarProps> = (props) => {
  const {
    customGroups,
    groupId,
    isAllActive,
    isFavoriteActive,
    isPinned,
    moreMenuItems,
    onClearClipboardItems,
    onClosePopover,
    onCloseSearchBar,
    onDeleteGroup,
    onEditGroup,
    onFocusSearch,
    onGroupPopoverSubmit,
    onKeywordChange,
    onMoreMenuClick,
    onOpenCreateGroup,
    onSelectAll,
    onSelectCustomGroup,
    onSelectFavorite,
    popoverGroup,
    popoverMode,
    popoverOpen,
    searchBlurToken,
    searchClearToken,
    searchFocusCursor,
    searchFocusToken,
    searchHandoffSessionId,
    searchOpen,
    searchValue,
  } = props;

  const { t } = useTranslation(["clipboard", "common"]);

  return (
    <div
      className="relative flex h-13 shrink-0 select-none items-center justify-between px-5"
      data-tauri-drag-region
    >
      <div className="w-8 shrink-0" />

      <div className="clipboard-header-content pointer-events-none absolute inset-0 flex items-center justify-center">
        {searchOpen ? (
          <div className="pointer-events-auto z-20 flex items-center gap-2">
            <SearchInput
              allowClear
              blurToken={searchBlurToken}
              className="w-64"
              clearToken={searchClearToken}
              focusCursor={searchFocusCursor}
              focusToken={searchFocusToken}
              handoffSessionId={searchHandoffSessionId}
              onChange={onKeywordChange}
              placeholder={t("header.searchPlaceholder")}
              size="small"
              value={searchValue}
            />
            <button
              className="cursor-pointer px-2.5 py-1 text-neutral-500 text-xs hover:text-neutral-900"
              onClick={onCloseSearchBar}
              type="button"
            >
              取消
            </button>
          </div>
        ) : (
          <div className="pointer-events-auto flex select-none items-center gap-2">
            <button
              className="mr-1 flex size-6 cursor-pointer items-center justify-center text-neutral-800 transition-opacity hover:opacity-70 dark:text-white/80"
              onClick={onFocusSearch}
              title="搜索 (⌘F)"
              type="button"
            >
              <i className="i-lucide:search size-4 stroke-[1.75]" />
            </button>

            <Dropdown
              menu={{
                items: [
                  {
                    danger: true,
                    icon: "i-lucide:trash-2",
                    key: "clearHistory",
                    label: "清空历史记录...",
                    onClick: onClearClipboardItems,
                  },
                ],
              }}
              trigger={["contextMenu"]}
            >
              <button
                className={cn(
                  "flex cursor-pointer items-center gap-1.5 rounded-full px-3 py-1 font-medium text-[13px] transition-all",
                  isAllActive
                    ? "bg-[#E5E7EB] text-[#111827] dark:bg-white/20 dark:text-white"
                    : "text-neutral-700 hover:bg-black/[0.04] hover:text-neutral-900 dark:text-neutral-300",
                )}
                onClick={onSelectAll}
                type="button"
              >
                <i
                  className={cn(
                    "i-lucide:history size-3.5 stroke-[1.75]",
                    isAllActive
                      ? "text-[#4B5563] dark:text-white/80"
                      : "text-neutral-400 dark:text-white/60",
                  )}
                />
                <span>剪贴板</span>
              </button>
            </Dropdown>

            <Dropdown
              menu={{
                items: [
                  {
                    danger: true,
                    icon: "i-lucide:trash-2",
                    key: "clearFavorites",
                    label: "清空历史记录...",
                    onClick: onClearClipboardItems,
                  },
                ],
              }}
              trigger={["contextMenu"]}
            >
              <button
                className={cn(
                  "flex cursor-pointer items-center gap-1.5 rounded-full px-3 py-1 font-medium text-[13px] transition-all",
                  isFavoriteActive
                    ? "bg-[#E5E7EB] text-[#111827] dark:bg-white/20 dark:text-white"
                    : "text-neutral-700 hover:bg-black/[0.04] hover:text-neutral-900 dark:text-neutral-300",
                )}
                onClick={onSelectFavorite}
                type="button"
              >
                <i
                  className={cn(
                    "i-lucide:star size-3.5 stroke-[1.75]",
                    isFavoriteActive
                      ? "fill-amber-500 text-amber-500 dark:fill-amber-400 dark:text-amber-400"
                      : "text-neutral-400 dark:text-white/60",
                  )}
                />
                <span>收藏</span>
              </button>
            </Dropdown>

            {customGroups.map((group) => {
              const isCurrent = groupId === group.id;
              const { color, icon } = parseGroupIcon(group.icon);
              const isEditingThis =
                popoverOpen &&
                popoverMode === "edit" &&
                popoverGroup?.id === group.id;

              const groupMenuItems: DropdownMenuItems = [
                {
                  icon: "i-lucide:edit-3",
                  key: "edit",
                  label: "编辑画板",
                  onClick: () => {
                    onEditGroup(group);
                  },
                },
                {
                  danger: true,
                  icon: "i-lucide:trash-2",
                  key: "delete",
                  label: "删除画板",
                  onClick: () => {
                    onDeleteGroup(group);
                  },
                },
              ];

              const tabButton = (
                <button
                  className={cn(
                    "flex cursor-pointer items-center gap-1.5 rounded-full px-3 py-1 font-medium text-[13px] transition-all",
                    isCurrent
                      ? "bg-[#E5E7EB] text-[#111827] dark:bg-white/20 dark:text-white"
                      : "text-neutral-700 hover:bg-black/[0.04] hover:text-neutral-900 dark:text-neutral-300",
                  )}
                  onClick={() => {
                    onSelectCustomGroup(group.id);
                  }}
                  type="button"
                >
                  {color ? (
                    <span
                      className="size-2.5 shrink-0 rounded-full transition-colors"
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

              return (
                <ClipboardGroupPopover
                  group={group}
                  key={group.id}
                  mode="edit"
                  onClose={onClosePopover}
                  onSubmit={onGroupPopoverSubmit}
                  open={isEditingThis}
                >
                  <Dropdown
                    menu={{ items: groupMenuItems }}
                    trigger={["contextMenu"]}
                  >
                    {tabButton}
                  </Dropdown>
                </ClipboardGroupPopover>
              );
            })}

            <ClipboardGroupPopover
              group={null}
              mode="create"
              onClose={onClosePopover}
              onSubmit={onGroupPopoverSubmit}
              open={popoverOpen && popoverMode === "create"}
            >
              <button
                className="ml-1 flex size-6 cursor-pointer items-center justify-center text-neutral-800 transition-opacity hover:opacity-70 dark:text-white/80"
                onClick={onOpenCreateGroup}
                title="新建画板"
                type="button"
              >
                <i className="i-lucide:plus size-4 stroke-[1.75]" />
              </button>
            </ClipboardGroupPopover>
          </div>
        )}
      </div>

      <div className="clipboard-header-content z-10 flex items-center gap-1">
        <SyncStatusIcons />
        <TransferCenter />
        {!isMobile() && (
          <Tooltip title={isPinned ? t("header.unpin") : t("header.pin")}>
            <button
              aria-label={isPinned ? t("header.unpin") : t("header.pin")}
              className={cn(
                "group flex size-7 cursor-pointer items-center justify-center rounded-full border-0 bg-transparent p-0 transition-all",
                isPinned
                  ? "bg-ant-primary/15 text-ant-primary opacity-100"
                  : "hover:bg-ant-fill-tertiary",
              )}
              onClick={() => {
                void toggleClipboardWindowPinned();
              }}
              type="button"
            >
              <i
                className={cn(
                  "size-3.75 transition-all",
                  isPinned
                    ? "i-lucide:pin-off"
                    : "i-lucide:pin translate-y-[0.5px] rotate-45 text-ant-tertiary group-hover:text-ant-text",
                )}
              />
            </button>
          </Tooltip>
        )}
        <Dropdown
          menu={{ items: moreMenuItems, onClick: onMoreMenuClick }}
          tooltip={t("header.moreActions")}
          trigger={MORE_ACTION_TRIGGER}
        >
          <button
            className="group flex size-7 cursor-pointer items-center justify-center rounded-full border-0 bg-transparent p-0 transition-colors hover:bg-ant-fill-tertiary"
            type="button"
          >
            <i className="i-lucide:more-horizontal size-4 text-ant-tertiary transition-colors group-hover:text-ant-text" />
          </button>
        </Dropdown>
      </div>
    </div>
  );
};

export default HeaderDesktopBar;
