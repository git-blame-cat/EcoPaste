import type { PreferenceTab } from "../../types/preferences";

export const dataTab: PreferenceTab = {
  icon: "i-lucide:database",
  id: "data",
  sections: [
    {
      id: "localData",
      settings: [
        {
          control: { type: "action" },
          id: "localData.dataDirectory",
          keywords: ["database", "sqlite", "local", "cache", "image", "icon"],
        },
        {
          control: { type: "action" },
          id: "localData.logDirectory",
          keywords: ["log", "diagnostic"],
        },
        {
          control: { type: "action" },
          id: "localData.cleanCache",
          keywords: ["cache", "clean", "storage"],
        },
      ],
    },
    {
      id: "backup",
      settings: [
        {
          control: { type: "action" },
          id: "backup.exportHistory",
          keywords: ["export", "backup", "history"],
        },
        {
          control: { type: "action" },
          id: "backup.importHistory",
          keywords: ["import", "backup", "history"],
        },
      ],
    },
    {
      id: "diagnostics",
      settings: [
        {
          control: { type: "action" },
          id: "diagnostics.windowLifecycle",
          keywords: ["window", "lifecycle", "debug", "phase"],
        },
        {
          control: { danger: true, type: "action" },
          id: "diagnostics.resetPreferences",
          keywords: ["reset", "preferences"],
        },
      ],
    },
    {
      id: "updates",
      settings: [
        {
          control: { type: "switch" },
          id: "updates.autoCheck",
          keywords: ["update", "version"],
          path: ["update", "autoCheck"],
          value: (settings) => {
            return settings.update.autoCheck;
          },
        },
        {
          control: {
            options: [
              { value: "daily" },
              { value: "weekly" },
              { value: "monthly" },
            ],
            type: "segmented",
          },
          disabledWhen: (settings) => {
            return !settings.update.autoCheck;
          },
          id: "updates.frequency",
          keywords: ["update", "frequency", "schedule"],
          parentId: "updates.autoCheck",
          path: ["update", "frequency"],
          value: (settings) => {
            return settings.update.frequency;
          },
        },
      ],
    },
  ],
};
