import type { PreferenceTab } from "../../types/preferences";

export const syncTab: PreferenceTab = {
  icon: "i-lucide:refresh-cw",
  id: "sync",
  sections: [
    {
      id: "syncBehavior",
      settings: [
        {
          control: { type: "switch" },
          id: "sync.enabled",
          keywords: ["sync", "device", "clipboard"],
          path: ["sync", "enabled"],
          value: (settings) => {
            return settings.sync.enabled;
          },
        },
        {
          control: { type: "switch" },
          id: "sync.autoWriteClipboard",
          keywords: ["sync", "clipboard", "write"],
          path: ["sync", "autoWriteClipboard"],
          value: (settings) => {
            return settings.sync.autoWriteClipboard;
          },
        },
        {
          control: { min: 0, suffixKey: "mb", type: "number" },
          id: "sync.autoUploadMaxMb",
          keywords: ["sync", "file", "upload", "size"],
          path: ["sync", "autoUploadMaxMb"],
          value: (settings) => {
            return settings.sync.autoUploadMaxMb;
          },
        },
        {
          control: { min: 0, suffixKey: "mb", type: "number" },
          id: "sync.autoDownloadMaxMb",
          keywords: ["sync", "file", "download", "size", "metadata"],
          path: ["sync", "autoDownloadMaxMb"],
          value: (settings) => {
            return settings.sync.autoDownloadMaxMb;
          },
        },
        {
          control: { type: "switch" },
          id: "sync.syncSensitive",
          keywords: ["sync", "sensitive", "secret"],
          path: ["sync", "syncSensitive"],
          value: (settings) => {
            return settings.sync.syncSensitive;
          },
        },
      ],
    },
    {
      id: "syncDevices",
      settings: [
        {
          control: { type: "syncManager" },
          id: "sync.devices",
          keywords: ["sync", "pair", "device"],
        },
      ],
    },
  ],
};
