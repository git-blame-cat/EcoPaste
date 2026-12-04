import { CAPTURE_KIND_OPTIONS } from "@/constants/captureKinds";
import type { PreferenceTab } from "../../types/preferences";

export const recordTab: PreferenceTab = {
  icon: "i-lucide:clipboard-plus",
  id: "record",
  sections: [
    {
      id: "capture",
      settings: [
        {
          control: { type: "switch" },
          id: "capture.text",
          keywords: ["text", "plain", "record"],
          path: ["clipboard", "capture", "text"],
          value: (settings) => {
            return settings.clipboard.capture.text;
          },
        },
        {
          control: { type: "switch" },
          id: "capture.html",
          keywords: ["html", "rich text", "format"],
          path: ["clipboard", "capture", "html"],
          value: (settings) => {
            return settings.clipboard.capture.html;
          },
        },
        {
          control: { type: "switch" },
          id: "capture.rtf",
          keywords: ["rtf", "rich text", "format"],
          path: ["clipboard", "capture", "rtf"],
          value: (settings) => {
            return settings.clipboard.capture.rtf;
          },
        },
        {
          control: { type: "switch" },
          id: "capture.image",
          keywords: ["image", "picture", "thumbnail"],
          path: ["clipboard", "capture", "image"],
          value: (settings) => {
            return settings.clipboard.capture.image;
          },
        },
        {
          control: { type: "switch" },
          id: "capture.files",
          keywords: ["file", "folder", "path"],
          path: ["clipboard", "capture", "files"],
          value: (settings) => {
            return settings.clipboard.capture.files;
          },
        },
        {
          control: { min: 0, suffixKey: "mb", type: "number" },
          id: "capture.maxTextMb",
          keywords: ["text", "size", "limit", "mb"],
          path: ["clipboard", "capture", "maxTextMb"],
          value: (settings) => {
            return settings.clipboard.capture.maxTextMb;
          },
        },
        {
          control: { min: 0, suffixKey: "mb", type: "number" },
          id: "capture.maxImageMb",
          keywords: ["image", "picture", "size", "limit", "mb"],
          path: ["clipboard", "capture", "maxImageMb"],
          value: (settings) => {
            return settings.clipboard.capture.maxImageMb;
          },
        },
        {
          control: {
            options: CAPTURE_KIND_OPTIONS,
            type: "sortableTree",
          },
          id: "capture.order",
          keywords: ["priority", "order", "format", "rich text"],
          path: ["clipboard", "capture", "order"],
          value: (settings) => {
            return settings.clipboard.capture.order;
          },
        },
      ],
    },
    {
      id: "source",
      settings: [
        {
          control: { type: "appExclusion" },
          id: "source.excludedApps",
          keywords: ["exclude", "ignore", "app", "source"],
          path: ["clipboard", "filters", "excludedAppIds"],
          value: (settings) => {
            return settings.clipboard.filters.excludedAppIds;
          },
        },
      ],
    },
    {
      id: "sensitive",
      settings: [
        {
          control: { type: "switch" },
          id: "sensitive.collectSecrets",
          keywords: ["token", "key", "secret", "code"],
          path: ["clipboard", "sensitive", "collectSecrets"],
          value: (settings) => {
            return settings.clipboard.sensitive.collectSecrets;
          },
        },
        {
          control: { type: "switch" },
          id: "sensitive.redactSecrets",
          keywords: ["token", "key", "secret", "redact", "mask"],
          path: ["clipboard", "sensitive", "redactSecrets"],
          value: (settings) => {
            return settings.clipboard.sensitive.redactSecrets;
          },
        },
      ],
    },
  ],
};
