import type { FC, MouseEventHandler } from "react";
import type { SyncChannelState } from "@/commands";
import { cn } from "@/utils/cn";
import { channelTextClassName } from "../SyncChannelVisual";

interface SyncStatusButtonProps {
  buttonClassName: string;
  icon: string;
  iconClassName: string;
  label: string;
  onClick?: MouseEventHandler<HTMLButtonElement>;
  state: SyncChannelState;
}

/** 渲染局域网与云端同步状态图标按钮。 */
const SyncStatusButton: FC<SyncStatusButtonProps> = (props) => {
  const { buttonClassName, icon, iconClassName, label, onClick, state } = props;
  const showErrorDot = state === "error" || state === "degraded";

  return (
    <button
      aria-label={label}
      className={cn(
        "relative flex cursor-pointer items-center justify-center rounded-full border-0 bg-transparent p-0 transition-colors hover:bg-ant-fill-tertiary",
        buttonClassName,
        channelTextClassName(state),
      )}
      onClick={onClick}
      type="button"
    >
      <i
        className={cn(
          icon,
          iconClassName,
          state === "connecting" && "animate-pulse",
        )}
      />
      {showErrorDot ? (
        <span
          className={cn(
            "absolute top-1 right-1 size-1.5 rounded-full",
            state === "error" ? "bg-ant-error" : "bg-ant-warning",
          )}
        />
      ) : null}
    </button>
  );
};

export default SyncStatusButton;
