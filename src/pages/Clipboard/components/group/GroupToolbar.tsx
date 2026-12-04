import type { FC, MouseEvent, RefObject } from "react";
import { useTranslation } from "react-i18next";
import ClipboardGroupIcon from "@/components/ClipboardGroupIcon";
import Dropdown, { type DropdownMenuItems } from "@/components/Dropdown";
import KeyHint from "@/components/KeyHint";
import Tooltip from "@/components/Tooltip";
import type {
  ClipboardCategory,
  ClipboardGroupIcon as ClipboardGroupIconValue,
  ClipboardGroupRecord,
  ClipboardRange,
} from "@/types/clipboard";
import { cn } from "@/utils/cn";
import { GroupSeparator } from "./GroupMenus";
import {
  buildMoreMenuGroupKey,
  CATEGORY_GROUP_OPTIONS,
  type CategoryGroupOption,
  GROUP_BUTTON_BASE_CLASS,
  RANGE_GROUP_OPTIONS,
  type RangeGroupOption,
} from "./groupHelpers";

interface GroupToolbarProps {
  category: ClipboardCategory | null;
  createMenuItems: DropdownMenuItems;
  customGroupAnchorRef: RefObject<HTMLSpanElement | null>;
  groupId: string | null;
  groupMenuItems: DropdownMenuItems;
  inlineCustomGroups: ClipboardGroupRecord[];
  moreMenuItems: DropdownMenuItems;
  onCreateGroup: () => void;
  onCustomGroupContextMenu: (event: MouseEvent<HTMLButtonElement>) => void;
  onGroupClick: (event: MouseEvent<HTMLButtonElement>) => void;
  onGroupMenuClick: (info: { key: string }) => void;
  onMoreMenuClick: (info: { key: string }) => Promise<void>;
  overflowCustomGroups: ClipboardGroupRecord[];
  range: ClipboardRange;
  toolbarRef: RefObject<HTMLDivElement | null>;
}

/** 渲染内联筛选按钮组、自定义分组与溢出菜单栏。 */
const GroupToolbar: FC<GroupToolbarProps> = (props) => {
  const {
    category,
    createMenuItems,
    customGroupAnchorRef,
    groupId,
    groupMenuItems,
    inlineCustomGroups,
    moreMenuItems,
    onCreateGroup,
    onCustomGroupContextMenu,
    onGroupClick,
    onGroupMenuClick,
    onMoreMenuClick,
    overflowCustomGroups,
    range,
    toolbarRef,
  } = props;

  const { t } = useTranslation(["clipboard", "common"]);

  const moreMenuSelectedKeys = groupId ? [buildMoreMenuGroupKey(groupId)] : [];
  const moreButtonSelected = overflowCustomGroups.some((record) => {
    return record.id === groupId;
  });

  const renderFilterButton = (options: {
    icon: ClipboardGroupIconValue;
    label: string;
    selected: boolean;
    showShortcutHint?: boolean;
    type: "category" | "range";
    value: ClipboardCategory | ClipboardRange;
  }) => {
    const { icon, label, selected, showShortcutHint, type, value } = options;

    return (
      <Tooltip key={`${type}:${value}`} title={label}>
        <button
          className={cn(GROUP_BUTTON_BASE_CLASS, {
            "bg-ant-primary text-ant-light-solid": selected,
            "text-ant-secondary hover:bg-ant-fill-tertiary": !selected,
          })}
          data-type={type}
          data-value={value}
          onClick={onGroupClick}
          type="button"
        >
          {showShortcutHint ? (
            <KeyHint hintKey="Q">
              <ClipboardGroupIcon icon={icon} selected={selected} />
            </KeyHint>
          ) : (
            <ClipboardGroupIcon icon={icon} selected={selected} />
          )}
        </button>
      </Tooltip>
    );
  };

  const renderRangeButton = ({ labelKey, value, icon }: RangeGroupOption) => {
    const selected = range === value;
    const nextRange =
      range === "all" ? "favorite" : range === "favorite" ? "all" : void 0;

    return renderFilterButton({
      icon,
      label: t(`clipboard:${labelKey}`),
      selected,
      showShortcutHint: nextRange === value,
      type: "range",
      value,
    });
  };

  const renderCategoryButton = ({
    labelKey,
    value,
    icon,
  }: CategoryGroupOption) => {
    return renderFilterButton({
      icon,
      label: t(`clipboard:${labelKey}`),
      selected: category === value,
      type: "category",
      value,
    });
  };

  return (
    <div
      className="flex items-center gap-1 overflow-hidden px-3 pb-2"
      data-tauri-drag-region
      ref={toolbarRef}
    >
      {RANGE_GROUP_OPTIONS.map(renderRangeButton)}
      <GroupSeparator />
      {CATEGORY_GROUP_OPTIONS.map(renderCategoryButton)}
      <GroupSeparator separatorRef={customGroupAnchorRef} />

      {inlineCustomGroups.length > 0 && (
        <div className="flex min-w-0 shrink-0 items-center gap-1 overflow-hidden">
          {inlineCustomGroups.map((record) => {
            const selected = groupId === record.id;

            return (
              <Dropdown
                key={record.id}
                menu={{
                  items: groupMenuItems,
                  onClick: onGroupMenuClick,
                }}
                tooltip={record.name}
                trigger={["contextMenu"]}
              >
                <button
                  className={cn(GROUP_BUTTON_BASE_CLASS, {
                    "bg-ant-primary text-ant-light-solid": selected,
                    "text-ant-secondary hover:bg-ant-fill-tertiary": !selected,
                  })}
                  data-group-id={record.id}
                  onClick={onGroupClick}
                  onContextMenu={onCustomGroupContextMenu}
                  type="button"
                >
                  <ClipboardGroupIcon icon={record.icon} selected={selected} />
                </button>
              </Dropdown>
            );
          })}
        </div>
      )}

      {overflowCustomGroups.length > 0 ? (
        <Dropdown
          menu={{
            items: moreMenuItems,
            onClick: onMoreMenuClick,
            selectedKeys: moreMenuSelectedKeys,
          }}
          tooltip={t("clipboard:groups.more")}
          trigger={["click"]}
        >
          <button
            className={cn(GROUP_BUTTON_BASE_CLASS, {
              "bg-ant-primary text-ant-light-solid": moreButtonSelected,
              "text-ant-secondary hover:bg-ant-fill-tertiary":
                !moreButtonSelected,
            })}
            type="button"
          >
            <KeyHint hintKey="N" onKeyPress={onCreateGroup}>
              <i aria-hidden className="i-lucide:more-horizontal text-sm!" />
            </KeyHint>
          </button>
        </Dropdown>
      ) : (
        <Dropdown
          menu={{
            items: createMenuItems,
            onClick: onMoreMenuClick,
          }}
          tooltip={t("clipboard:groups.add")}
          trigger={["contextMenu"]}
        >
          <button
            className={cn(
              GROUP_BUTTON_BASE_CLASS,
              "text-ant-secondary hover:bg-ant-fill-tertiary",
            )}
            onClick={onCreateGroup}
            type="button"
          >
            <KeyHint hintKey="N" onKeyPress={onCreateGroup}>
              <i aria-hidden className="i-lucide:plus text-sm!" />
            </KeyHint>
          </button>
        </Dropdown>
      )}
    </div>
  );
};

export default GroupToolbar;
