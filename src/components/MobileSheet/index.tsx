import type { FC, ReactNode } from "react";
import { useTranslation } from "react-i18next";
import Drawer from "@/components/Drawer";
import { cn } from "@/utils/cn";

export interface MobileSheetProps {
  afterOpenChange?: (open: boolean) => void;
  bodyClassName?: string;
  children: ReactNode;
  extra?: ReactNode;
  footer?: ReactNode;
  /** 面板高度，默认按内容自适应（最大 86dvh）；虚拟列表场景可传如 "80dvh"。 */
  height?: number | string;
  icon?: ReactNode;
  maskClosable?: boolean;
  onClose: () => void;
  open: boolean;
  /** 默认 true；列表使用虚拟滚动时传 false，由子组件自行管理滚动。 */
  scrollable?: boolean;
  subtitle?: ReactNode;
  title?: ReactNode;
}

/**
 * 移动端底部面板统一外壳：顶部圆角 + 拖拽条 + 标题栏 + 安全区底栏。
 */
const MobileSheet: FC<MobileSheetProps> = (props) => {
  const {
    afterOpenChange,
    bodyClassName,
    children,
    extra,
    footer,
    height = "auto",
    icon,
    maskClosable = true,
    onClose,
    open,
    scrollable = true,
    subtitle,
    title,
  } = props;
  const { t } = useTranslation("common");

  return (
    <Drawer
      afterOpenChange={afterOpenChange}
      classNames={{
        section: "!rounded-t-6 !overflow-hidden !bg-ant-container",
        wrapper: "!rounded-t-6 !overflow-hidden",
      }}
      closable={false}
      destroyOnHidden
      mask={{ closable: maskClosable }}
      onClose={onClose}
      open={open}
      placement="bottom"
      rootClassName="mobile-managed-drawer"
      size={height}
      styles={{
        body: {
          display: "flex",
          flexDirection: "column",
          minHeight: 0,
          overflow: "hidden",
          padding: 0,
        },
        header: { display: "none" },
        section: {
          maxHeight: "88dvh",
        },
        wrapper: {
          maxHeight: "88dvh",
        },
      }}
    >
      <div className="flex shrink-0 justify-center pt-2.5 pb-1">
        <span className="h-1 w-9 rounded-full bg-ant-fill-secondary" />
      </div>

      {title !== void 0 || extra !== void 0 ? (
        <div className="flex shrink-0 items-center gap-2.5 border-ant-border-secondary border-b px-4 pt-1 pb-3">
          {icon ? (
            <div className="flex shrink-0 items-center justify-center">
              {icon}
            </div>
          ) : null}

          <div className="min-w-0 flex-1">
            {title !== void 0 ? (
              <div className="truncate font-semibold text-ant-text text-base leading-tight">
                {title}
              </div>
            ) : null}
            {subtitle ? (
              <div className="mt-0.5 truncate text-ant-secondary text-xs leading-tight">
                {subtitle}
              </div>
            ) : null}
          </div>

          {extra ? (
            <div className="flex shrink-0 items-center gap-1">{extra}</div>
          ) : null}

          <button
            aria-label={t("actions.close")}
            className="flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-full border-none bg-ant-fill-quaternary text-ant-secondary transition-colors active:bg-ant-fill-tertiary"
            onClick={onClose}
            type="button"
          >
            <i className="i-lucide:x size-4" />
          </button>
        </div>
      ) : null}

      <div
        className={cn(
          "min-h-0 min-w-0 flex-1",
          {
            "flex flex-col overflow-hidden": !scrollable,
            "overflow-y-auto overflow-x-hidden px-4 py-3.5": scrollable,
          },
          bodyClassName,
        )}
        style={
          scrollable && !footer
            ? { paddingBottom: "calc(1rem + var(--mobile-safe-area-bottom))" }
            : void 0
        }
      >
        {children}
      </div>

      {footer ? (
        <div className="mobile-safe-area-bottom shrink-0 border-ant-border-secondary border-t bg-ant-container px-4 pt-3">
          {footer}
        </div>
      ) : null}
    </Drawer>
  );
};

export default MobileSheet;
