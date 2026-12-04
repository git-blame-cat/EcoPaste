import { ITEM_ACTION_OPTIONS } from "@/constants/itemActions";
import type { Settings } from "@/types/settings";
import { isAndroid } from "@/utils/is";
import type { PreferenceTab } from "../../types/preferences";

const CLICK_ACTION_OPTIONS = [
  { value: "disabled" },
  { value: "singleClickPaste" },
  { value: "doubleClickPaste" },
  { value: "singleClickCopy" },
  { value: "doubleClickCopy" },
];

const MIDDLE_CLICK_ACTION_OPTIONS = [
  { value: "disabled" },
  { value: "singleClickPaste" },
  { value: "singleClickPastePlain" },
  { value: "singleClickCopy" },
  { value: "singleClickCopyPlain" },
];

export const reuseTab: PreferenceTab = {
  icon: "i-lucide:mouse-pointer-click",
  id: "reuse",
  sections: [
    {
      id: "paste",
      settings: [
        {
          control: {
            options: CLICK_ACTION_OPTIONS,
            type: "segmented",
          },
          id: "paste.autoPaste",
          keywords: ["paste", "click", "auto"],
          path: ["clipboard", "content", "autoPaste"],
          value: (settings) => {
            return settings.clipboard.content.autoPaste;
          },
        },
        {
          control: {
            options: MIDDLE_CLICK_ACTION_OPTIONS,
            type: "segmented",
          },
          id: "paste.middleClick",
          keywords: ["paste", "middle click", "mouse"],
          path: ["clipboard", "content", "middleClick"],
          value: (settings) => {
            return settings.clipboard.content.middleClick;
          },
        },
        {
          control: { type: "switch" },
          id: "paste.plainDefault",
          keywords: ["plain", "paste", "format"],
          path: ["clipboard", "content", "pastePlain"],
          value: (settings) => {
            return settings.clipboard.content.pastePlain;
          },
        },
        {
          control: { type: "switch" },
          id: "paste.fileMode",
          keywords: ["file", "path", "paste"],
          path: ["clipboard", "content", "pasteFilesAsPath"],
          value: (settings) => {
            return settings.clipboard.content.pasteFilesAsPath;
          },
        },
      ],
    },
    {
      id: "copy",
      settings: [
        {
          control: { type: "switch" },
          id: "copy.plainDefault",
          keywords: ["copy", "plain", "format"],
          path: ["clipboard", "content", "copyPlain"],
          value: (settings) => {
            return settings.clipboard.content.copyPlain;
          },
        },
        {
          control: { type: "switch" },
          id: "copy.hideWindow",
          keywords: ["copy", "hide", "window"],
          path: ["clipboard", "content", "copyThenHideWindow"],
          value: (settings) => {
            return settings.clipboard.content.copyThenHideWindow;
          },
        },
        {
          control: { type: "switch" },
          id: "copy.updateOnReuse",
          keywords: ["copy", "paste", "reuse", "sort", "frequency"],
          path: ["clipboard", "content", "updateOnReuse"],
          value: (settings) => {
            return settings.clipboard.content.updateOnReuse;
          },
        },
        {
          control: { type: "switch" },
          id: "copy.sound",
          keywords: ["sound", "feedback", "copy"],
          path: ["clipboard", "feedback", "copySound"],
          value: (settings) => {
            return settings.clipboard.feedback.copySound;
          },
        },
      ],
    },
    {
      id: "actions",
      settings: [
        ...(!isAndroid
          ? [
              {
                control: { type: "switch" } as const,
                id: "actions.alwaysShow",
                keywords: ["action", "hover", "buttons", "always", "visible"],
                path: [
                  "clipboard",
                  "content",
                  "alwaysShowItemActions",
                ] as const,
                value: (settings: Settings) => {
                  return settings.clipboard.content.alwaysShowItemActions;
                },
              },
            ]
          : []),
        {
          control: {
            options: ITEM_ACTION_OPTIONS,
            orderPath: ["clipboard", "content", "itemActionOrder"],
            type: "sortableCheckboxTree",
          },
          id: "actions.visible",
          keywords: ["action", "hover", "buttons"],
          path: ["clipboard", "content", "itemActions"],
          value: (settings) => {
            return {
              order: settings.clipboard.content.itemActionOrder,
              selected: settings.clipboard.content.itemActions,
            };
          },
        },
        {
          control: { type: "switch" },
          id: "actions.deleteConfirm",
          keywords: ["delete", "confirm"],
          path: ["clipboard", "content", "deleteConfirm"],
          value: (settings) => {
            return settings.clipboard.content.deleteConfirm;
          },
        },
        {
          control: { type: "switch" },
          id: "actions.deleteFavoriteConfirm",
          keywords: ["delete", "favorite", "confirm"],
          path: ["clipboard", "content", "deleteFavoriteConfirm"],
          value: (settings) => {
            return settings.clipboard.content.deleteFavoriteConfirm;
          },
        },
        {
          control: { type: "switch" },
          id: "actions.deleteFavoriteItems",
          keywords: ["delete", "favorite", "allow"],
          path: ["clipboard", "content", "deleteFavoriteItems"],
          value: (settings) => {
            return settings.clipboard.content.deleteFavoriteItems;
          },
        },
        {
          control: { type: "switch" },
          id: "actions.deletePinnedConfirm",
          keywords: ["delete", "pinned", "pin", "confirm"],
          path: ["clipboard", "content", "deletePinnedConfirm"],
          value: (settings) => {
            return settings.clipboard.content.deletePinnedConfirm;
          },
        },
        {
          control: { type: "switch" },
          id: "actions.deletePinnedItems",
          keywords: ["delete", "pinned", "pin", "allow"],
          path: ["clipboard", "content", "deletePinnedItems"],
          value: (settings) => {
            return settings.clipboard.content.deletePinnedItems;
          },
        },
        {
          control: { type: "switch" },
          id: "actions.deleteFavoriteItemsOnlyInFavoriteGroup",
          keywords: ["delete", "favorite", "group"],
          path: [
            "clipboard",
            "content",
            "deleteFavoriteItemsOnlyInFavoriteGroup",
          ],
          value: (settings) => {
            return settings.clipboard.content
              .deleteFavoriteItemsOnlyInFavoriteGroup;
          },
        },
      ],
    },
  ],
};
