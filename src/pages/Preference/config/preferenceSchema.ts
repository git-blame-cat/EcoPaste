import type { PreferenceSetting, PreferenceTab } from "../types/preferences";
import { aboutTab } from "./sections/aboutTab";
import { dataTab } from "./sections/dataTab";
import { organizeTab } from "./sections/organizeTab";
import { recordTab } from "./sections/recordTab";
import { reuseTab } from "./sections/reuseTab";
import { shortcutsTab } from "./sections/shortcutsTab";
import { syncTab } from "./sections/syncTab";
import { workflowTab } from "./sections/workflowTab";

export const preferenceTabs: PreferenceTab[] = [
  recordTab,
  organizeTab,
  reuseTab,
  workflowTab,
  shortcutsTab,
  dataTab,
  syncTab,
  aboutTab,
];

/**
 * 按稳定 setting id 查找偏好设置项，供其它窗口复用偏好 schema。
 */
export function findPreferenceSetting(
  settingId: string,
): PreferenceSetting | null {
  for (const tab of preferenceTabs) {
    for (const section of tab.sections) {
      const setting = section.settings.find((item) => {
        return item.id === settingId;
      });

      if (setting) return setting;
    }
  }

  return null;
}

/**
 * 按稳定 section id 取偏好设置项；平台条件已由 schema 自身处理。
 */
export function findPreferenceSectionSettings(
  sectionId: string,
): PreferenceSetting[] {
  for (const tab of preferenceTabs) {
    const section = tab.sections.find((item) => {
      return item.id === sectionId;
    });

    if (section) return section.settings;
  }

  return [];
}

/**
 * 必需设置缺失属于 schema 维护错误，调用方无需静默降级。
 */
export function requirePreferenceSetting(settingId: string): PreferenceSetting {
  const setting = findPreferenceSetting(settingId);
  if (!setting) {
    throw new Error(`Preference setting not found: ${settingId}`);
  }

  return setting;
}

export const allPreferenceSettings = preferenceTabs.flatMap((tab) => {
  return tab.sections.flatMap((section) => {
    return section.settings.map((setting) => {
      return { section, setting, tab };
    });
  });
});
