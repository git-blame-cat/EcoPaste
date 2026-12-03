import { Input, Tag } from "antd";
import type { ChangeEvent, FC, ReactNode, RefObject } from "react";
import { useTranslation } from "react-i18next";
import { useSnapshot } from "valtio";
import type {
  ChangeStorageLocationResult,
  CleanCacheResult,
  ExportHistoryBackupResult,
  StorageLocation,
} from "@/commands";
import MobilePageShell from "@/components/MobilePageShell";
import { router } from "@/router";
import { androidState, openAndroidPermissionsModal } from "@/stores/android";
import type { Settings } from "@/types/settings";
import { cn } from "@/utils/cn";
import { preferenceTabs } from "../config/preferenceSchema";
import { PREFERENCE_TAB_META } from "../constants";
import type {
  PreferenceSetting,
  PreferenceStorageState,
  PreferenceTab,
  PreferenceTabId,
  SettingValue,
} from "../types/preferences";
import {
  translatePreferenceSection,
  translatePreferenceTab,
} from "../utils/preferenceI18n";
import type { PreferenceSearchResult } from "../utils/preferenceSearch";
import { formatBytes } from "../utils/storageUsage";
import PreferenceSearchResults from "./PreferenceSearchResults";
import PreferenceSection from "./PreferenceSection";

interface MobilePreferenceViewProps {
  activeTab: PreferenceTab;
  appVersion: string;
  contentRef: RefObject<HTMLElement | null>;
  detailTabId: PreferenceTabId | null;
  highlightTarget: { settingId: string; token: number } | null;
  onActionComplete?: (
    setting: PreferenceSetting,
    result?:
      | ChangeStorageLocationResult
      | CleanCacheResult
      | ExportHistoryBackupResult,
  ) => void;
  onBackToHome: () => void;
  onExitPreference: () => void;
  onOpenTab: (tabId: PreferenceTabId) => void;
  onPickSearchResult: (result: PreferenceSearchResult) => void;
  onSearchChange: (event: ChangeEvent<HTMLInputElement>) => void;
  onSettingChange: (
    setting: PreferenceSetting,
    value: SettingValue,
  ) => Promise<void>;
  searchQuery: string;
  searchResults: PreferenceSearchResult[];
  settings: Settings;
  shouldReduceMotion: boolean;
  storageLocation: StorageLocation | null;
  storageState: PreferenceStorageState;
  usedBytes: number | null;
}

const GENERAL_TAB_IDS: PreferenceTabId[] = [
  "record",
  "reuse",
  "organize",
  "workflow",
  "shortcuts",
];
const SYNC_DATA_TAB_IDS: PreferenceTabId[] = ["sync", "data"];

const TAB_ICON_TONE: Record<PreferenceTabId, string> = {
  about: "bg-ant-fill-tertiary text-ant-secondary",
  data: "bg-ant-warning-bg text-ant-warning",
  organize: "bg-ant-info-bg text-ant-info",
  record: "bg-ant-primary-bg text-ant-primary",
  reuse: "bg-ant-success-bg text-ant-success",
  shortcuts: "bg-ant-fill-tertiary text-ant-text",
  sync: "bg-ant-info-bg text-ant-info",
  workflow: "bg-ant-primary-bg text-ant-primary",
};

/**
 * Android 偏好设置双层结构：首页分组入口 + 二级分类详情页。
 */
const MobilePreferenceView: FC<MobilePreferenceViewProps> = (props) => {
  const {
    activeTab,
    appVersion,
    contentRef,
    detailTabId,
    highlightTarget,
    onActionComplete,
    onBackToHome,
    onExitPreference,
    onOpenTab,
    onPickSearchResult,
    onSearchChange,
    onSettingChange,
    searchQuery,
    searchResults,
    settings,
    shouldReduceMotion,
    storageLocation,
    storageState,
    usedBytes,
  } = props;
  const { t } = useTranslation(["preferences", "common"]);
  const androidSnapshot = useSnapshot(androidState);

  function handleOpenUpdate() {
    void router.navigate("/update");
  }

  function handleOpenAbout() {
    onOpenTab("about");
  }

  if (detailTabId !== null) {
    return (
      <MobilePageShell
        bindAndroidBack
        contentClassName="space-y-4"
        mainRef={contentRef}
        onBack={onBackToHome}
        title={translatePreferenceTab(t, activeTab)}
      >
        <div className="space-y-4">
          {activeTab.sections.map((section) => {
            return (
              <PreferenceSection
                highlightedSettingId={highlightTarget?.settingId ?? null}
                highlightToken={highlightTarget?.token ?? 0}
                key={section.id}
                onActionComplete={onActionComplete}
                onChange={onSettingChange}
                section={section}
                settings={settings}
                shouldReduceMotion={shouldReduceMotion}
                storageLocation={storageLocation}
              />
            );
          })}
        </div>
      </MobilePageShell>
    );
  }

  const tabsById = new Map(
    preferenceTabs.map((tab) => {
      return [tab.id, tab];
    }),
  );
  const generalTabs = GENERAL_TAB_IDS.map((id) => {
    return tabsById.get(id);
  }).filter((tab): tab is PreferenceTab => {
    return tab !== void 0;
  });
  const syncDataTabs = SYNC_DATA_TAB_IDS.map((id) => {
    return tabsById.get(id);
  }).filter((tab): tab is PreferenceTab => {
    return tab !== void 0;
  });
  const aboutTab = tabsById.get("about");

  const modeStatus = androidSnapshot.status;
  const modeLabel = !modeStatus?.modeSelected
    ? t("common:androidPermissions.status.pending")
    : modeStatus.mode === "full"
      ? t("common:androidPermissions.modes.full.title")
      : t("common:androidPermissions.modes.basic.title");
  const modeColor = !modeStatus?.modeSelected
    ? "warning"
    : modeStatus.mode === "full"
      ? "blue"
      : "default";

  const storageLabel =
    storageState === "ready" && usedBytes !== null
      ? formatBytes(usedBytes)
      : storageState === "loading"
        ? t("preferences:storage.loading")
        : void 0;

  return (
    <MobilePageShell
      bindAndroidBack
      contentClassName="space-y-4"
      onBack={onExitPreference}
      subHeader={
        <div className="px-4 pb-3">
          <div className="relative z-3 w-full">
            <Input
              allowClear
              autoCapitalize="off"
              autoCorrect="off"
              className="rounded-3 border-ant-border-secondary bg-ant-fill-quaternary text-ant-text"
              onChange={onSearchChange}
              placeholder={t("preferences:search.placeholder")}
              prefix={
                <i
                  aria-hidden="true"
                  className="i-lucide:search text-ant-secondary text-base"
                />
              }
              spellCheck={false}
              value={searchQuery}
            />

            <PreferenceSearchResults
              onPick={onPickSearchResult}
              query={searchQuery.trim()}
              results={searchResults}
              shouldReduceMotion={shouldReduceMotion}
            />
          </div>
        </div>
      }
      title={t("preferences:title")}
    >
      <PreferenceGroupCard title={t("preferences:mobileGroups.system")}>
        <PreferenceEntryRow
          badge={
            <Tag className="m-0" color={modeColor}>
              {modeLabel}
            </Tag>
          }
          icon="i-lucide:shield-check"
          iconClassName="bg-ant-primary-bg text-ant-primary"
          onClick={openAndroidPermissionsModal}
          subtitle={t("common:androidPermissions.description")}
          title={t("common:androidPermissions.title")}
        />
      </PreferenceGroupCard>

      {generalTabs.length > 0 ? (
        <PreferenceGroupCard title={t("preferences:mobileGroups.general")}>
          {generalTabs.map((tab) => {
            const subtitle = tab.sections
              .map((section) => {
                return translatePreferenceSection(t, section, "title");
              })
              .join(" · ");

            function handleOpenCategory() {
              onOpenTab(tab.id);
            }

            return (
              <PreferenceEntryRow
                icon={PREFERENCE_TAB_META[tab.id].icon}
                iconClassName={TAB_ICON_TONE[tab.id]}
                key={tab.id}
                onClick={handleOpenCategory}
                subtitle={subtitle}
                title={translatePreferenceTab(t, tab)}
              />
            );
          })}
        </PreferenceGroupCard>
      ) : null}

      {syncDataTabs.length > 0 ? (
        <PreferenceGroupCard title={t("preferences:mobileGroups.syncAndData")}>
          {syncDataTabs.map((tab) => {
            const subtitle = tab.sections
              .map((section) => {
                return translatePreferenceSection(t, section, "title");
              })
              .join(" · ");

            function handleOpenCategory() {
              onOpenTab(tab.id);
            }

            return (
              <PreferenceEntryRow
                badge={
                  tab.id === "data" && storageLabel ? (
                    <span className="font-mono text-ant-secondary text-xs">
                      {storageLabel}
                    </span>
                  ) : (
                    void 0
                  )
                }
                icon={PREFERENCE_TAB_META[tab.id].icon}
                iconClassName={TAB_ICON_TONE[tab.id]}
                key={tab.id}
                onClick={handleOpenCategory}
                subtitle={subtitle}
                title={translatePreferenceTab(t, tab)}
              />
            );
          })}
        </PreferenceGroupCard>
      ) : null}

      <PreferenceGroupCard title={t("preferences:mobileGroups.about")}>
        {aboutTab ? (
          <PreferenceEntryRow
            badge={
              appVersion ? (
                <span className="font-mono text-ant-secondary text-xs">
                  v{appVersion}
                </span>
              ) : (
                void 0
              )
            }
            icon={PREFERENCE_TAB_META.about.icon}
            iconClassName={TAB_ICON_TONE.about}
            onClick={handleOpenAbout}
            subtitle={aboutTab.sections
              .map((section) => {
                return translatePreferenceSection(t, section, "title");
              })
              .join(" · ")}
            title={translatePreferenceTab(t, aboutTab)}
          />
        ) : null}

        <PreferenceEntryRow
          icon="i-lucide:download-cloud"
          iconClassName="bg-ant-success-bg text-ant-success"
          onClick={handleOpenUpdate}
          title={t("preferences:about.checkUpdates")}
        />
      </PreferenceGroupCard>
    </MobilePageShell>
  );
};

interface PreferenceGroupCardProps {
  children: ReactNode;
  title: string;
}

const PreferenceGroupCard: FC<PreferenceGroupCardProps> = (props) => {
  const { children, title } = props;

  return (
    <section className="space-y-1.5">
      <div className="px-1 font-semibold text-ant-secondary text-xs uppercase tracking-wide">
        {title}
      </div>
      <div className="divide-y divide-ant-split overflow-hidden rounded-4 border border-ant-border-secondary bg-ant-container">
        {children}
      </div>
    </section>
  );
};

interface PreferenceEntryRowProps {
  badge?: ReactNode;
  icon: string;
  iconClassName: string;
  onClick: () => void;
  subtitle?: string;
  title: string;
}

const PreferenceEntryRow: FC<PreferenceEntryRowProps> = (props) => {
  const { badge, icon, iconClassName, onClick, subtitle, title } = props;

  return (
    <button
      className="flex w-full cursor-pointer items-center gap-3 border-0 bg-transparent px-3.5 py-3 text-left transition-colors active:bg-ant-fill-quaternary"
      onClick={onClick}
      type="button"
    >
      <span
        className={cn(
          "flex size-8.5 shrink-0 items-center justify-center rounded-2.5",
          iconClassName,
        )}
      >
        <i aria-hidden="true" className={cn("size-4.5", icon)} />
      </span>

      <div className="min-w-0 flex-1">
        <div className="truncate font-medium text-ant-text text-sm leading-snug">
          {title}
        </div>
        {subtitle ? (
          <div className="mt-0.5 truncate text-ant-secondary text-xs leading-snug">
            {subtitle}
          </div>
        ) : null}
      </div>

      {badge ? <div className="shrink-0">{badge}</div> : null}

      <i
        aria-hidden="true"
        className="i-lucide:chevron-right size-4 shrink-0 text-ant-tertiary"
      />
    </button>
  );
};

export default MobilePreferenceView;
