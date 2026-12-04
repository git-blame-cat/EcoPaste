import { BYTES_PER_GB } from "../../constants";
import type { PreferenceTab } from "../../types/preferences";

const CLIPBOARD_SORT_OPTIONS = [
  { value: "createdAtDesc" },
  { value: "updatedAtDesc" },
  { value: "useCountDesc" },
];

export const organizeTab: PreferenceTab = {
  icon: "i-lucide:history",
  id: "organize",
  sections: [
    {
      id: "history",
      settings: [
        {
          control: { type: "retention" },
          id: "history.retention",
          keywords: ["retention", "cleanup", "history"],
          path: ["clipboard", "history", "retention"],
          value: (settings) => {
            return settings.clipboard.history.retention;
          },
        },
        {
          control: { min: 0, suffixKey: "items", type: "number" },
          id: "history.maxCount",
          keywords: ["max", "count", "limit"],
          path: ["clipboard", "history", "maxCount"],
          value: (settings) => {
            return settings.clipboard.history.maxCount;
          },
        },
        {
          control: {
            max: Math.floor(Number.MAX_SAFE_INTEGER / BYTES_PER_GB),
            min: 0,
            suffixKey: "gb",
            type: "number",
            unitScale: BYTES_PER_GB,
          },
          id: "history.maxStorageBytes",
          keywords: ["storage", "quota", "limit", "GB"],
          path: ["clipboard", "history", "maxStorageBytes"],
          value: (settings) => {
            return settings.clipboard.history.maxStorageBytes;
          },
        },
        {
          control: {
            max: 100,
            min: 2,
            suffixKey: "percent",
            type: "number",
          },
          id: "history.storageCleanupTriggerPercent",
          keywords: ["storage", "quota", "trigger", "percent"],
          path: ["clipboard", "history", "storageCleanupTriggerPercent"],
          value: (settings) => {
            return settings.clipboard.history.storageCleanupTriggerPercent;
          },
        },
        {
          control: {
            max: 99,
            min: 1,
            suffixKey: "percent",
            type: "number",
          },
          id: "history.storageCleanupTargetPercent",
          keywords: ["storage", "quota", "target", "percent"],
          path: ["clipboard", "history", "storageCleanupTargetPercent"],
          value: (settings) => {
            return settings.clipboard.history.storageCleanupTargetPercent;
          },
        },
        {
          control: { min: 1, suffixKey: "minutes", type: "number" },
          id: "history.storageCheckMinIntervalMinutes",
          keywords: ["storage", "check", "throttle", "interval"],
          path: ["clipboard", "history", "storageCheckMinIntervalMinutes"],
          value: (settings) => {
            return settings.clipboard.history.storageCheckMinIntervalMinutes;
          },
        },
        {
          control: { min: 1, suffixKey: "minutes", type: "number" },
          id: "history.storageFallbackIntervalMinutes",
          keywords: ["storage", "fallback", "interval"],
          path: ["clipboard", "history", "storageFallbackIntervalMinutes"],
          value: (settings) => {
            return settings.clipboard.history.storageFallbackIntervalMinutes;
          },
        },
        {
          control: { min: 0, suffixKey: "hours", type: "number" },
          id: "history.cleanupIntervalHours",
          keywords: ["cleanup", "interval", "schedule"],
          path: ["clipboard", "history", "cleanupIntervalHours"],
          value: (settings) => {
            return settings.clipboard.history.cleanupIntervalHours;
          },
        },
      ],
    },
    {
      id: "organizing",
      settings: [
        {
          control: { type: "switch" },
          id: "organizing.autoFavorite",
          keywords: ["note", "favorite", "auto"],
          path: ["clipboard", "content", "autoFavorite"],
          value: (settings) => {
            return settings.clipboard.content.autoFavorite;
          },
        },
      ],
    },
    {
      id: "groups",
      settings: [
        {
          control: { type: "action" },
          id: "organizing.customGroups",
          keywords: ["group", "folder", "organize"],
        },
      ],
    },
    {
      id: "search",
      settings: [
        {
          control: { type: "switch" },
          id: "search.defaultFocus",
          keywords: ["search", "focus", "open"],
          path: ["clipboard", "search", "defaultFocus"],
          value: (settings) => {
            return settings.clipboard.search.defaultFocus;
          },
        },
        {
          control: { type: "switch" },
          id: "search.clearOnHide",
          keywords: ["search", "clear", "hide"],
          path: ["clipboard", "search", "clearOnHide"],
          value: (settings) => {
            return settings.clipboard.search.clearOnHide;
          },
        },
        {
          control: { options: CLIPBOARD_SORT_OPTIONS, type: "select" },
          id: "search.sort",
          keywords: ["sort", "frequency", "usage", "created", "updated"],
          path: ["clipboard", "content", "sort"],
          value: (settings) => {
            return settings.clipboard.content.sort;
          },
        },
      ],
    },
  ],
};
