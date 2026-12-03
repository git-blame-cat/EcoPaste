import type { FC, ReactNode, RefObject } from "react";
import { useTranslation } from "react-i18next";
import Drawer from "@/components/Drawer";
import { useAndroidBack } from "@/hooks/useAndroidBack";
import { cn } from "@/utils/cn";

export interface MobilePageShellProps {
  /** 是否自动将 onBack 接入 Android 系统返回键。默认 false（Hosted in Drawer 时由 Drawer 负责）。 */
  bindAndroidBack?: boolean;
  children: ReactNode;
  className?: string;
  contentClassName?: string;
  extra?: ReactNode;
  footer?: ReactNode;
  headerClassName?: string;
  mainRef?: RefObject<HTMLElement | null>;
  onBack?: () => void;
  /** 默认 true；列表使用虚拟滚动时传 false，由子组件自行管理滚动。 */
  scrollable?: boolean;
  subHeader?: ReactNode;
  subtitle?: ReactNode;
  title: ReactNode;
}

export interface MobilePageDrawerProps
  extends Omit<MobilePageShellProps, "bindAndroidBack" | "onBack"> {
  afterOpenChange?: (open: boolean) => void;
  onClose: () => void;
  open: boolean;
}

/**
 * 移动端全屏页面统一外壳：单行安全区顶栏 + 主滚动区 + 可选固定底栏。
 */
export const MobilePageShell: FC<MobilePageShellProps> = (props) => {
  const {
    bindAndroidBack = false,
    children,
    className,
    contentClassName,
    extra,
    footer,
    headerClassName,
    mainRef,
    onBack,
    scrollable = true,
    subHeader,
    subtitle,
    title,
  } = props;
  const { t } = useTranslation("common");

  function handleAndroidPageBack() {
    onBack?.();
  }

  useAndroidBack(
    bindAndroidBack && onBack !== void 0,
    handleAndroidPageBack,
    "page",
  );

  return (
    <div
      className={cn(
        "flex h-dvh w-full flex-col overflow-hidden bg-ant-layout text-ant-text",
        className,
      )}
    >
      <header
        className={cn(
          "mobile-safe-area-top relative z-20 shrink-0 border-ant-border-secondary border-b bg-ant-container",
          headerClassName,
        )}
      >
        <div className="flex min-h-12 items-center gap-2.5 px-4 py-2">
          {onBack ? (
            <button
              aria-label={t("actions.back")}
              className="flex size-8 shrink-0 cursor-pointer items-center justify-center rounded-2.5 border-none bg-ant-fill-quaternary text-ant-text transition-colors active:bg-ant-fill-tertiary"
              onClick={onBack}
              type="button"
            >
              <i className="i-lucide:chevron-left size-4.5" />
            </button>
          ) : null}

          <div className="min-w-0 flex-1">
            <div className="truncate font-semibold text-ant-text text-base leading-tight">
              {title}
            </div>
            {subtitle ? (
              <div className="mt-0.5 truncate text-ant-secondary text-xs leading-tight">
                {subtitle}
              </div>
            ) : null}
          </div>

          {extra ? (
            <div className="flex shrink-0 items-center gap-1">{extra}</div>
          ) : null}
        </div>

        {subHeader}
      </header>

      <main
        className={cn(
          "min-h-0 min-w-0 flex-1",
          {
            "flex flex-col overflow-hidden": !scrollable,
            "overflow-y-auto overflow-x-hidden px-4 py-4": scrollable,
          },
          contentClassName,
        )}
        ref={mainRef}
        style={
          scrollable && !footer
            ? { paddingBottom: "calc(1rem + var(--mobile-safe-area-bottom))" }
            : void 0
        }
      >
        {children}
      </main>

      {footer ? (
        <footer className="mobile-safe-area-bottom shrink-0 border-ant-border-secondary border-t bg-ant-container px-4 pt-3">
          {footer}
        </footer>
      ) : null}
    </div>
  );
};

/**
 * 移动端全屏二级页面抽屉：从右侧推入铺满视口，避免抽屉套抽屉。
 */
export const MobilePageDrawer: FC<MobilePageDrawerProps> = (props) => {
  const { afterOpenChange, onClose, open, ...shellProps } = props;

  return (
    <Drawer
      afterOpenChange={afterOpenChange}
      classNames={{
        section: "!bg-ant-layout",
      }}
      closable={false}
      destroyOnHidden
      onClose={onClose}
      open={open}
      placement="right"
      rootClassName="mobile-managed-drawer"
      size="100%"
      styles={{
        body: {
          overflow: "hidden",
          padding: 0,
        },
        header: { display: "none" },
      }}
    >
      <MobilePageShell {...shellProps} onBack={onClose} />
    </Drawer>
  );
};

export default MobilePageShell;
