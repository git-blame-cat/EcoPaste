import type { FC, MouseEvent } from "react";
import { cn } from "@/utils/cn";
import type { TransferFilter } from "./transferCenterHelpers";

export interface TransferFilterTabItem {
  count: number;
  key: TransferFilter;
  label: string;
}

interface TransferFilterTabsProps {
  filter: TransferFilter;
  mobile?: boolean;
  onSelectFilter: (event: MouseEvent<HTMLButtonElement>) => void;
  tabs: TransferFilterTabItem[];
}

/** 渲染传输任务状态筛选切换栏。 */
const TransferFilterTabs: FC<TransferFilterTabsProps> = (props) => {
  const { filter, mobile = false, onSelectFilter, tabs } = props;

  return (
    <div
      className={cn(
        "flex items-center gap-1 bg-ant-fill-tertiary p-1",
        mobile ? "rounded-3" : "shrink-0 rounded-2",
      )}
    >
      {tabs.map((tab) => {
        const selected = filter === tab.key;

        return (
          <button
            aria-pressed={selected}
            className={cn(
              "flex flex-1 cursor-pointer items-center justify-center gap-1 border-0 text-xs transition-colors",
              mobile ? "rounded-2 py-1.5" : "rounded-1.5 py-1",
              {
                "bg-ant-container font-medium text-ant-text shadow-xs":
                  selected,
                "bg-transparent text-ant-secondary": !selected && mobile,
                "bg-transparent text-ant-secondary hover:text-ant-text":
                  !selected && !mobile,
              },
            )}
            data-filter={tab.key}
            key={tab.key}
            onClick={onSelectFilter}
            type="button"
          >
            <span>{tab.label}</span>
            <span className="tabular-nums opacity-75">{tab.count}</span>
          </button>
        );
      })}
    </div>
  );
};

export default TransferFilterTabs;
