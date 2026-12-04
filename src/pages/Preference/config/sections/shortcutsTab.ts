import type { Settings } from "@/types/settings";
import { isWin } from "@/utils/is";
import type { PreferenceTab } from "../../types/preferences";

export const shortcutsTab: PreferenceTab = {
  icon: "i-lucide:keyboard",
  id: "shortcuts",
  sections: [
    {
      id: "globalShortcuts",
      settings: [
        {
          control: { type: "shortcutRecorder" },
          id: "shortcuts.openClipboard",
          keywords: ["shortcut", "hotkey", "open"],
          path: ["shortcuts", "openClipboard"],
          value: (settings) => {
            return settings.shortcuts.openClipboard;
          },
        },
        {
          control: { type: "shortcutRecorder" },
          id: "shortcuts.openPreference",
          keywords: ["shortcut", "hotkey", "preference"],
          path: ["shortcuts", "openPreference"],
          value: (settings) => {
            return settings.shortcuts.openPreference;
          },
        },
        ...(isWin
          ? [
              {
                control: { type: "switch" } as const,
                id: "shortcuts.winV",
                keywords: [
                  "win",
                  "winv",
                  "windows",
                  "clipboard history",
                  "super",
                ],
                path: ["shortcuts", "winV"] as const,
                value: (settings: Settings) => {
                  return settings.shortcuts.winV;
                },
              },
            ]
          : []),
      ],
    },
  ],
};
