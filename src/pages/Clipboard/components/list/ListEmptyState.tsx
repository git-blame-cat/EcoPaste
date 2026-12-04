import { Empty, Spin } from "antd";
import type { FC } from "react";
import { useTranslation } from "react-i18next";
import type {
  ClipboardGroupRecord,
  ClipboardKind,
  ClipboardRange,
} from "@/types/clipboard";
import { cn } from "@/utils/cn";
import { isMobile } from "@/utils/is";
import { getCurrentGroupName, getEmptyDescription } from "./listHelpers";

/** 列表首次加载中的居中 Spin。 */
export const ListLoadingState: FC = () => {
  return (
    <div className="flex flex-1 items-center justify-center">
      <Spin />
    </div>
  );
};

interface ListEmptyStateProps {
  category: ClipboardKind | null;
  customGroups: ClipboardGroupRecord[];
  groupId: string | null;
  keyword: string;
  range: ClipboardRange;
}

/** 空历史 / 空检索结果提示视图。 */
export const ListEmptyState: FC<ListEmptyStateProps> = (props) => {
  const { category, customGroups, groupId, keyword, range } = props;
  const { t } = useTranslation("clipboard");
  const currentGroupName = getCurrentGroupName(customGroups, groupId);
  const description = getEmptyDescription(
    t,
    keyword,
    range,
    category,
    groupId,
    currentGroupName,
  );

  return (
    <div
      className="flex flex-1 flex-col items-center justify-center"
      data-tauri-drag-region
    >
      <Empty description={description} image={Empty.PRESENTED_IMAGE_SIMPLE} />
    </div>
  );
};

/** 虚拟滚动尚未补齐范围时的卡片占位骨架。 */
export const ListPlaceholderItem: FC = () => {
  return (
    <div
      aria-hidden="true"
      className="flex aspect-square h-full shrink-0 items-center px-[6px] pt-0 pb-2.5"
    >
      <div
        className={cn(
          "size-full",
          !isMobile() && "clipboard-card-selection-shell",
        )}
      >
        <div className="flex size-full animate-pulse flex-col justify-between rounded-[16px] bg-white/70 p-3.5 shadow-xs">
          <div className="h-[60px] w-full rounded-xl bg-slate-200/60" />
          <div className="mt-3 flex flex-1 flex-col gap-2">
            <span className="h-3 w-9/12 rounded-xs bg-slate-200/60" />
            <span className="h-3 w-6/12 rounded-xs bg-slate-200/60" />
          </div>
        </div>
      </div>
    </div>
  );
};
